//! JA4 from a trusted TLS-terminating proxy.
//!
//! The Axum adapter serves plain HTTP and never sees a TLS `ClientHello`, so on
//! its own it reports JA4 as `NotExposed`. A TLS-terminating proxy in front of
//! it (`FoxIO`'s nginx module, `HAProxy`'s ja4 module, the Apache Traffic Server
//! plugin, …) can compute JA4 and forward it in a header. The adapter records
//! that header only when the direct TCP peer is inside an operator-configured
//! CIDR allowlist; from any other peer JA4 stays `NotExposed`, so clients
//! cannot forge it. List only proxies the operator runs: shared provider ranges
//! such as `CloudFront`'s let any of that provider's customers pass the check.

use std::fmt;
use std::net::SocketAddr;

use anyhow::{Context as _, bail};
use edgezero_core::env_config::EnvConfig;
use edgezero_core::http::{HeaderMap, HeaderName};
use edgezero_core::ja4::{CapturedJa4, Ja4Unavailable};
use edgezero_core::manifest::{BakedManifest, ManifestJa4Source};
use ipnet::IpNet;

use crate::geo::ProtectedCloudFrontAlb;
use crate::peer_networks::PeerNetworks;
use crate::trusted_proxy::{ProxyTrustConfigError, is_forwarding_header};

/// The fixed header `CloudFront` writes the viewer's JA4 to when an origin request policy includes it.
const CLOUDFRONT_JA4_HEADER: &str = "cloudfront-viewer-ja4-fingerprint";

/// `EDGEZERO__ADAPTER__JA4_HEADER`: the header the trusted proxy writes JA4 to.
const HEADER_KEY: [&str; 2] = ["adapter", "ja4_header"];
/// `EDGEZERO__ADAPTER__JA4_TRUSTED_PROXY_CIDRS`: comma-separated proxy CIDRs or IPs.
const TRUSTED_PROXIES_KEY: [&str; 2] = ["adapter", "ja4_trusted_proxy_cidrs"];

/// Operator configuration for reading JA4 from a trusted proxy header.
#[derive(Clone)]
pub struct TrustedJa4Header {
    header: HeaderName,
    trusted_proxies: PeerNetworks,
}

impl fmt::Debug for TrustedJa4Header {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TrustedJa4Header")
            .field("header", &self.header)
            .field("network_count", &self.trusted_proxies.len())
            .finish()
    }
}

impl TrustedJa4Header {
    /// Record the client's JA4 for this request.
    ///
    /// A peer inside the allowlist yields the header's capture (`Captured`,
    /// `Missing` or `Malformed`). An unknown or untrusted peer yields
    /// `NotExposed`, and the header is ignored.
    pub(crate) fn capture(&self, peer: Option<SocketAddr>, headers: &HeaderMap) -> CapturedJa4 {
        if peer.is_some_and(|address| self.trusted_proxies.trusts(address.ip())) {
            CapturedJa4::from_trusted_proxy_header(headers.get_all(&self.header))
        } else {
            CapturedJa4::Unavailable(Ja4Unavailable::NotExposed)
        }
    }

    /// Read the configuration from `EDGEZERO__ADAPTER__JA4_HEADER` and
    /// `EDGEZERO__ADAPTER__JA4_TRUSTED_PROXY_CIDRS`.
    ///
    /// Returns `Ok(None)` when neither variable is set.
    ///
    /// # Errors
    /// Fails closed when only one variable is set or [`Self::parse`] rejects the settings.
    #[inline]
    pub fn from_env(env: &EnvConfig) -> anyhow::Result<Option<Self>> {
        match (env.get(&HEADER_KEY), env.get(&TRUSTED_PROXIES_KEY)) {
            (None, None) => Ok(None),
            (Some(header), Some(proxies)) => Self::parse(header, proxies).map(Some),
            _ => bail!(
                "EDGEZERO__ADAPTER__JA4_HEADER and EDGEZERO__ADAPTER__JA4_TRUSTED_PROXY_CIDRS \
                 must be set together"
            ),
        }
    }

    /// Trust `header` only from peers inside `trusted_proxies`.
    ///
    /// IPv4-mapped IPv6 networks and peers match as IPv4.
    ///
    /// # Errors
    /// Rejects empty lists, more than 256 entries (before deduplication), any
    /// `/0` network, and networks that individually or together trust all of IPv4,
    /// including through IPv4-mapped IPv6 addresses.
    #[inline]
    pub fn new(
        header: HeaderName,
        trusted_proxies: Vec<IpNet>,
    ) -> Result<Self, ProxyTrustConfigError> {
        if trusted_proxies.is_empty() {
            return Err(ProxyTrustConfigError);
        }
        Ok(Self {
            header,
            trusted_proxies: PeerNetworks::from_nets(trusted_proxies)?,
        })
    }

    /// Parse a header name and a comma-separated list of CIDRs or bare IPs.
    ///
    /// # Errors
    /// Applies the network rules of [`Self::new`] and rejects invalid header names,
    /// lists over 16 KiB, empty or invalid entries, and ASCII control characters
    /// other than horizontal tabs. Only spaces and tabs are trimmed from entries.
    /// Errors do not include the offending proxy entry.
    #[inline]
    pub fn parse(header_name: &str, proxy_list: &str) -> anyhow::Result<Self> {
        let header = HeaderName::from_bytes(header_name.trim().as_bytes())
            .context("invalid JA4 proxy header name")?;
        let trusted_proxies =
            PeerNetworks::new(proxy_list.split(',')).context("invalid JA4 trusted proxy list")?;
        Ok(Self {
            header,
            trusted_proxies,
        })
    }
}

/// The JA4 source of one managed listener.
#[derive(Clone, Debug)]
pub(crate) enum Ja4Selection {
    /// An operator-run proxy named by `EDGEZERO__ADAPTER__JA4_*`.
    Generic(TrustedJa4Header),
    /// `CloudFront-Viewer-JA4-Fingerprint` from a peer the protected `CloudFront` Geo path admits.
    ProtectedCloudFront(ProtectedCloudFrontAlb),
}

impl Ja4Selection {
    /// Capture JA4 for one request from the listener's owned socket peer.
    pub(crate) fn capture(&self, peer: Option<SocketAddr>, headers: &HeaderMap) -> CapturedJa4 {
        match self {
            Self::Generic(config) => config.capture(peer, headers),
            Self::ProtectedCloudFront(policy) => {
                if policy.admits(peer) {
                    CapturedJa4::from_trusted_proxy_header(headers.get_all(CLOUDFRONT_JA4_HEADER))
                } else {
                    CapturedJa4::Unavailable(Ja4Unavailable::NotExposed)
                }
            }
        }
    }

    /// Reject a generic header the managed listener would never see: it strips every
    /// forwarding header before it reads JA4.
    pub(crate) fn check_managed(&self) -> anyhow::Result<()> {
        match self {
            Self::Generic(config) if is_forwarding_header(&config.header) => bail!(
                "JA4 proxy header `{}` is a forwarding header, which the managed listener removes \
                 before reading JA4",
                config.header.as_str()
            ),
            Self::Generic(_) | Self::ProtectedCloudFront(_) => Ok(()),
        }
    }

    /// Resolve the managed listener's JA4 source from `[adapters.axum.ja4] source`, the
    /// resolved Geo selection's protected `CloudFront` path, and the generic proxy settings.
    ///
    /// # Errors
    /// Protected JA4 needs a Geo selection that carries the protected path (`CloudFront` or a
    /// supplied provider) and cannot be combined with generic proxy JA4. A generic header in
    /// the forwarding family is rejected.
    pub(crate) fn resolve(
        manifest: &BakedManifest,
        protected_path: Option<ProtectedCloudFrontAlb>,
        generic: Option<TrustedJa4Header>,
    ) -> anyhow::Result<Option<Self>> {
        let source = match manifest {
            BakedManifest::Present(baked) => baked
                .adapter_entry("axum")
                .and_then(|(_, adapter)| adapter.ja4)
                .and_then(|ja4| ja4.source),
            BakedManifest::Absent | BakedManifest::Malformed(_) | _ => None,
        };
        match source {
            None => {
                let selection = generic.map(Self::Generic);
                if let Some(generic_selection) = &selection {
                    generic_selection.check_managed()?;
                }
                Ok(selection)
            }
            Some(ManifestJa4Source::ProtectedCloudFront) => {
                if generic.is_some() {
                    bail!(
                        "protected CloudFront JA4 cannot be combined with EDGEZERO__ADAPTER__JA4_* settings"
                    );
                }
                let policy = protected_path.context(
                    "protected CloudFront JA4 requires a CloudFront or supplied Geo selection",
                )?;
                Ok(Some(Self::ProtectedCloudFront(policy)))
            }
            Some(_) => bail!("unsupported Axum JA4 source"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::TrustedJa4Header;
    use edgezero_core::env_config::EnvConfig;
    use edgezero_core::http::{HeaderMap, HeaderName, HeaderValue};
    use edgezero_core::ja4::{CapturedJa4, Ja4Source, Ja4Unavailable};

    const FINGERPRINT: &str = "t13d1516h2_8daaf6152771_e5627efa2ab1";

    fn headers(values: &[&'static str]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for value in values {
            headers.append("x-ja4", HeaderValue::from_static(value));
        }
        headers
    }

    fn config() -> TrustedJa4Header {
        TrustedJa4Header::parse("X-JA4", "10.0.0.0/8, 192.0.2.7, 2001:db8::/32")
            .expect("should parse config")
    }

    #[test]
    fn ja4_proxy_trusted_peer_header_is_captured() {
        for peer in [
            "10.1.2.3:443",
            "192.0.2.7:1",
            "[::ffff:10.0.0.1]:1",
            "[2001:db8::1]:1",
        ] {
            let captured =
                config().capture(Some(peer.parse().expect("peer")), &headers(&[FINGERPRINT]));
            assert!(
                matches!(
                    captured,
                    CapturedJa4::Captured {
                        source: Ja4Source::TrustedProxyHeader,
                        ..
                    }
                ),
                "should capture from trusted peer {peer}"
            );
        }
    }

    #[test]
    fn ja4_proxy_mapped_entries_match_ipv4_and_mapped_peers() {
        for (proxies, allowed_peer, denied_peer) in [
            ("::ffff:127.0.0.1", "127.0.0.1:1", "127.0.0.2:1"),
            (
                "::ffff:127.0.0.1/128",
                "[::ffff:127.0.0.1]:1",
                "127.0.0.2:1",
            ),
            ("::ffff:10.0.0.0/104", "10.1.2.3:1", "11.0.0.1:1"),
            (
                "::ffff:10.0.0.0/104",
                "[::ffff:10.9.9.9]:1",
                "[::ffff:11.0.0.1]:1",
            ),
        ] {
            let config = TrustedJa4Header::parse("x-ja4", proxies).expect("should parse config");
            let capture = |peer: &str| {
                config.capture(Some(peer.parse().expect("peer")), &headers(&[FINGERPRINT]))
            };
            assert!(
                matches!(capture(allowed_peer), CapturedJa4::Captured { .. }),
                "{proxies} should trust {allowed_peer}"
            );
            assert_eq!(
                capture(denied_peer),
                CapturedJa4::Unavailable(Ja4Unavailable::NotExposed),
                "{proxies} should not trust {denied_peer}"
            );
        }
    }

    #[test]
    fn ja4_proxy_untrusted_or_unknown_peer_is_not_exposed() {
        let not_exposed = CapturedJa4::Unavailable(Ja4Unavailable::NotExposed);
        for address in [
            Some("192.0.2.8:1"),
            Some("11.0.0.1:1"),
            Some("[2001:db9::1]:1"),
            None,
        ] {
            let peer = address.map(|text| text.parse().expect("peer"));
            assert_eq!(
                config().capture(peer, &headers(&[FINGERPRINT])),
                not_exposed
            );
        }
    }

    #[test]
    fn ja4_proxy_trusted_peer_reports_missing_and_malformed() {
        let peer = Some("10.0.0.1:1".parse().expect("peer"));
        assert_eq!(
            config().capture(peer, &headers(&[])),
            CapturedJa4::Unavailable(Ja4Unavailable::Missing)
        );
        for values in [&["not-a-ja4"][..], &[FINGERPRINT, FINGERPRINT]] {
            assert_eq!(
                config().capture(peer, &headers(values)),
                CapturedJa4::Unavailable(Ja4Unavailable::Malformed)
            );
        }
    }

    #[test]
    fn ja4_proxy_config_rejects_unsafe_or_invalid_input() {
        for (header, proxies) in [
            ("x-ja4", ""),
            ("x-ja4", " , "),
            ("x-ja4", "10.0.0.1,"),
            ("x-ja4", "10.0.0.1,,10.0.0.2"),
            ("x-ja4", "10.0.0.1\n"),
            ("x-ja4", "not-an-ip"),
            ("x-ja4", "10.0.0.0/33"),
            ("x-ja4", "0.0.0.0/0"),
            ("x-ja4", "::/0"),
            ("x-ja4", "::ffff:0:0/96"),
            ("x-ja4", "::ffff:10.0.0.0/80"),
            ("x-ja4", "::/64"),
            ("bad header", "10.0.0.1"),
        ] {
            assert!(
                TrustedJa4Header::parse(header, proxies).is_err(),
                "should reject {header:?} / {proxies:?}"
            );
        }
    }

    #[test]
    fn ja4_proxy_rejects_combined_ipv4_coverage() {
        let proxies = "0.0.0.0/1,128.0.0.0/1";
        let _parse_error = TrustedJa4Header::parse("x-ja4", proxies).unwrap_err();
        let env = EnvConfig::from_vars([
            ("EDGEZERO__ADAPTER__JA4_HEADER", "x-ja4"),
            ("EDGEZERO__ADAPTER__JA4_TRUSTED_PROXY_CIDRS", proxies),
        ]);
        let _env_error = TrustedJa4Header::from_env(&env).unwrap_err();
    }

    #[test]
    fn ja4_proxy_list_limits_apply_before_trimming_and_deduplication() {
        let parse = |list: &str| TrustedJa4Header::parse("x-ja4", list);
        parse(&["127.0.0.1"; 256].join(",")).unwrap();
        let _too_many = parse(&["127.0.0.1"; 257].join(",")).unwrap_err();
        let exact = format!("\t127.0.0.1{}", " ".repeat(0x4000 - 10));
        parse(&exact).unwrap();
        let _too_long = parse(&format!("{exact} ")).unwrap_err();
        let error = parse("bad-entry").unwrap_err();
        assert!(!format!("{error:#}").contains("bad-entry"));
    }

    #[test]
    fn ja4_proxy_typed_networks_are_checked_and_normalized() {
        let new = |networks| TrustedJa4Header::new(HeaderName::from_static("x-ja4"), networks);
        let mapped = "::ffff:10.0.0.0/104".parse().unwrap();
        new(vec![]).unwrap_err();
        new(vec![mapped; 257]).unwrap_err();
        new(vec!["::/0".parse().unwrap()]).unwrap_err();
        let all_ipv4 = vec![
            "0.0.0.0/1".parse().unwrap(),
            "::ffff:128.0.0.0/97".parse().unwrap(),
        ];
        new(all_ipv4).unwrap_err();

        let config = new(vec![mapped; 256]).expect("should accept mapped networks");
        let peer = "10.1.2.3:443".parse().unwrap();
        assert!(matches!(
            config.capture(Some(peer), &headers(&[FINGERPRINT])),
            CapturedJa4::Captured { .. }
        ));
    }

    #[test]
    fn ja4_proxy_env_requires_both_settings() {
        let header = ("EDGEZERO__ADAPTER__JA4_HEADER", "x-ja4");
        let proxies = ("EDGEZERO__ADAPTER__JA4_TRUSTED_PROXY_CIDRS", "10.0.0.0/8");
        assert!(
            TrustedJa4Header::from_env(&EnvConfig::from_vars(Vec::<(&str, &str)>::new()))
                .expect("should accept no config")
                .is_none()
        );
        assert!(
            TrustedJa4Header::from_env(&EnvConfig::from_vars([header, proxies]))
                .expect("should accept full config")
                .is_some()
        );
        for partial in [[header], [proxies]] {
            let _error = TrustedJa4Header::from_env(&EnvConfig::from_vars(partial))
                .expect_err("should require both settings");
        }
    }

    #[test]
    fn ja4_selection_requires_a_protected_path_and_no_generic_proxy() {
        use super::Ja4Selection;
        use crate::geo::{NativeGeo, NativeGeoPlan, ProtectedCloudFrontAlb};
        use edgezero_core::manifest::{BakedManifest, Manifest};
        let protected = Manifest::from_baked_json(
            r#"{"adapters":{"axum":{"ja4":{"source":"protected-cloudfront"}}}}"#,
        );
        let policy = ProtectedCloudFrontAlb::new(["10.0.0.0/24"], "x-origin-verify").unwrap();
        assert!(
            Ja4Selection::resolve(&BakedManifest::Absent, Some(policy.clone()), None)
                .unwrap()
                .is_none()
        );
        assert!(matches!(
            Ja4Selection::resolve(&BakedManifest::Absent, None, Some(config())),
            Ok(Some(Ja4Selection::Generic(_)))
        ));
        assert!(matches!(
            Ja4Selection::resolve(&protected, Some(policy.clone()), None),
            Ok(Some(Ja4Selection::ProtectedCloudFront(_)))
        ));
        let no_path = Ja4Selection::resolve(&protected, None, None).unwrap_err();
        assert!(no_path.to_string().contains("requires"), "{no_path}");
        let combined = Ja4Selection::resolve(&protected, Some(policy), Some(config())).unwrap_err();
        assert!(
            combined.to_string().contains("cannot be combined"),
            "{combined}"
        );
        assert!(
            NativeGeoPlan::Ready(NativeGeo::Off)
                .protected_path()
                .is_none(),
            "Geo off carries no protected path"
        );
    }

    #[test]
    fn managed_ja4_rejects_forwarding_header_names() {
        use super::Ja4Selection;
        use edgezero_core::manifest::BakedManifest;
        for name in [
            "x-forwarded-ja4",
            "X-Forwarded-JA4",
            "forwarded",
            "Forwarded",
        ] {
            // The unmanaged converter keeps forwarding headers, so the name still parses there.
            let generic = TrustedJa4Header::parse(name, "10.0.0.1").expect("should parse config");
            let error = Ja4Selection::resolve(&BakedManifest::Absent, None, Some(generic.clone()))
                .expect_err("the managed listener strips forwarding headers before reading JA4");
            assert!(error.to_string().contains("forwarding header"), "{error}");
            let _error = Ja4Selection::Generic(generic)
                .check_managed()
                .expect_err("a forwarding header name is rejected");
        }
        Ja4Selection::Generic(config())
            .check_managed()
            .expect("a dedicated header name is accepted");
    }
}
