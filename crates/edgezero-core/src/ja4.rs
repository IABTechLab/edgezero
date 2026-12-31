//! Client JA4 TLS fingerprints captured by adapters.
//!
//! JA4 is a TLS client fingerprinting method by `FoxIO`, licensed under
//! BSD-3-Clause. JA4+ is a trademark of `FoxIO`. Other JA4+ methods are not
//! provided. Fingerprints come from trusted runtime APIs and are never
//! inferred from unchecked client-supplied headers; Axum may capture an
//! explicitly configured header from a trusted proxy peer, or the fixed
//! `CloudFront-Viewer-JA4-Fingerprint` header from a protected `CloudFront` ALB
//! peer.

use std::fmt;

use crate::error::EdgeError;
use crate::http::HeaderValue;

/// Byte offset of the `_` that ends `JA4_a`.
const SUMMARY_END: usize = 10;
/// Byte offset of the `_` that ends `JA4_b`.
const CIPHER_HASH_END: usize = 23;
/// Length in bytes of a JA4 fingerprint, which ends with `JA4_c`.
const JA4_LEN: usize = 36;

/// A JA4 TLS client fingerprint, validated as `a_b_c`.
///
/// `Debug` is redacted and there is no `Display` or `Serialize`; read the value
/// explicitly with [`Ja4Fingerprint::as_str`] or a section accessor.
#[derive(Clone, PartialEq, Eq)]
pub struct Ja4Fingerprint(Box<str>);

impl Ja4Fingerprint {
    /// The full 36-character fingerprint.
    #[inline]
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// `FoxIO` `JA4_b`: truncated SHA-256 of the sorted cipher suites.
    #[inline]
    #[must_use]
    pub fn cipher_hash(&self) -> &str {
        self.0
            .get(SUMMARY_END + 1..CIPHER_HASH_END)
            .unwrap_or_default()
    }

    /// `FoxIO` `JA4_c`: truncated SHA-256 of the sorted extensions and signature algorithms.
    #[inline]
    #[must_use]
    pub fn extension_hash(&self) -> &str {
        self.0.get(CIPHER_HASH_END + 1..JA4_LEN).unwrap_or_default()
    }

    /// Validate `value` as a JA4 fingerprint without normalising it.
    ///
    /// # Errors
    /// Returns a bad-request error for any value that is not a JA4
    /// fingerprint. The error never contains the input.
    #[inline]
    pub fn parse(value: &str) -> Result<Self, EdgeError> {
        let valid = value.len() == JA4_LEN
            && value
                .bytes()
                .enumerate()
                .all(|(position, byte)| match position {
                    // Protocol: TLS, QUIC or DTLS.
                    0 => matches!(byte, b't' | b'q' | b'd'),
                    // TLS version code; tolerant of future codes.
                    1 | 2 => matches!(byte, b'a'..=b'z' | b'0'..=b'9'),
                    // SNI: domain or IP/none.
                    3 => matches!(byte, b'd' | b'i'),
                    // Cipher and extension counts.
                    4..=7 => byte.is_ascii_digit(),
                    // First and last ALPN characters.
                    8 | 9 => byte.is_ascii_alphanumeric(),
                    SUMMARY_END | CIPHER_HASH_END => byte == b'_',
                    // `JA4_b` and `JA4_c`: lowercase hex.
                    _ => matches!(byte, b'0'..=b'9' | b'a'..=b'f'),
                });
        if valid {
            Ok(Self(Box::from(value)))
        } else {
            Err(EdgeError::bad_request("invalid JA4 fingerprint"))
        }
    }

    /// `FoxIO` `JA4_a`: protocol, TLS version, SNI, cipher and extension counts, ALPN.
    #[inline]
    #[must_use]
    pub fn summary(&self) -> &str {
        self.0.get(..SUMMARY_END).unwrap_or_default()
    }
}

impl fmt::Debug for Ja4Fingerprint {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Ja4Fingerprint([redacted])")
    }
}

/// What an adapter captured for this request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CapturedJa4 {
    /// A validated fingerprint with its provenance.
    Captured {
        /// The validated fingerprint.
        fingerprint: Ja4Fingerprint,
        /// Where the fingerprint came from.
        source: Ja4Source,
    },
    /// No fingerprint is available, with the reason.
    Unavailable(Ja4Unavailable),
}

impl CapturedJa4 {
    /// Map a runtime TLS accessor's result. An empty value is `Missing`;
    /// invalid values are discarded.
    #[inline]
    #[must_use]
    pub fn from_runtime_tls(value: Option<&str>) -> Self {
        value.map_or(Self::Unavailable(Ja4Unavailable::Missing), |present| {
            Self::validated(present, Ja4Source::RuntimeTls)
        })
    }

    /// Map the values of a JA4 header from a proxy peer the adapter has
    /// already verified as trusted.
    ///
    /// No field, or one empty field, is `Missing`. Exactly one field must be a
    /// valid fingerprint;
    /// a repeated field, non-UTF-8 bytes or an invalid value is `Malformed`
    /// and discarded. Callers must not pass headers from unverified peers.
    #[inline]
    #[must_use]
    pub fn from_trusted_proxy_header<'value, I>(values: I) -> Self
    where
        I: IntoIterator<Item = &'value HeaderValue>,
    {
        let mut fields = values.into_iter();
        match (fields.next(), fields.next()) {
            (None, _) => Self::Unavailable(Ja4Unavailable::Missing),
            (Some(field), None) => field
                .to_str()
                .map_or(Self::Unavailable(Ja4Unavailable::Malformed), |value| {
                    Self::validated(value, Ja4Source::TrustedProxyHeader)
                }),
            (Some(_), Some(_)) => Self::Unavailable(Ja4Unavailable::Malformed),
        }
    }

    /// Capture a present provider value, discarding it when invalid.
    ///
    /// Providers report an empty value when they have no fingerprint (for
    /// example Cloudflare on a resumed TLS session), so empty is `Missing`.
    fn validated(value: &str, source: Ja4Source) -> Self {
        if value.is_empty() {
            return Self::Unavailable(Ja4Unavailable::Missing);
        }
        Ja4Fingerprint::parse(value).map_or(
            Self::Unavailable(Ja4Unavailable::Malformed),
            |fingerprint| Self::Captured {
                fingerprint,
                source,
            },
        )
    }
}

/// Where a captured fingerprint came from.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Ja4Source {
    /// Computed by the runtime that terminated the client's TLS connection.
    RuntimeTls,
    /// Computed by a TLS-terminating proxy and read from an operator-configured
    /// header, only when the direct peer is a configured trusted proxy.
    TrustedProxyHeader,
}

/// Why no fingerprint was captured.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Ja4Unavailable {
    /// The provider returned a value that failed validation; it was discarded.
    Malformed,
    /// The provider exposes JA4 but supplied none for this request.
    Missing,
    /// No trusted JA4 provider is available for this request.
    NotExposed,
}

#[cfg(test)]
pub(crate) mod tests {
    use crate::http::HeaderValue;
    use crate::ja4::{CapturedJa4, Ja4Fingerprint, Ja4Source, Ja4Unavailable};

    /// The example from the `FoxIO` JA4 technical details.
    pub(crate) const FOXIO_EXAMPLE: &str = "t13d1516h2_8daaf6152771_e5627efa2ab1";

    #[test]
    fn ja4_accepts_valid_fingerprints() {
        for value in [
            FOXIO_EXAMPLE,
            "q13d0310h3_55b375c5d22e_cd85d2d88918",
            "d12i0000h2_000000000000_000000000000",
            "t13i1516H2_8daaf6152771_e5627efa2ab1",
            "t1ad151600_8daaf6152771_e5627efa2ab1",
        ] {
            let parsed = Ja4Fingerprint::parse(value).expect("should accept JA4");
            assert_eq!(parsed.as_str(), value, "{value}: round trip");
            if value == FOXIO_EXAMPLE {
                assert_eq!(parsed.summary(), "t13d1516h2", "{value}: summary");
                assert_eq!(parsed.cipher_hash(), "8daaf6152771", "{value}: cipher hash");
                assert_eq!(
                    parsed.extension_hash(),
                    "e5627efa2ab1",
                    "{value}: extension hash"
                );
            }
        }
    }

    #[test]
    fn ja4_rejects_invalid_values() {
        let non_ascii = format!("t13d1516h2_8daaf6152771_e5627efa2a{}", '\u{e9}');
        for value in [
            "",
            "t13d1516h2_8daaf6152771_e5627efa2ab",
            "t13d1516h2_8daaf6152771_e5627efa2ab11",
            " t13d1516h2_8daaf6152771_e5627efa2ab",
            "t13d1516h2_8daaf6152771_e5627efa2ab ",
            "t13d1516h2_8DAAF6152771_e5627efa2ab1",
            "t13d1516h2_8daaf6152771_E5627EFA2AB1",
            "t13d1516h2-8daaf6152771_e5627efa2ab1",
            "t13d1516h2_8daaf6152771-e5627efa2ab1",
            "t13d1516h28daaf6152771_e5627efa2ab12",
            "x13d1516h2_8daaf6152771_e5627efa2ab1",
            "t13x1516h2_8daaf6152771_e5627efa2ab1",
            "t13d15a6h2_8daaf6152771_e5627efa2ab1",
            "t13d1516h__8daaf6152771_e5627efa2ab1",
            "t13d1516_2_8daaf6152771_e5627efa2ab1",
            "t_3d1516h2_8daaf6152771_e5627efa2ab1",
            "t1_d1516h2_8daaf6152771_e5627efa2ab1",
            "tX3d1516h2_8daaf6152771_e5627efa2ab1",
            "t13d1516h2_8daaf615277g_e5627efa2ab1",
            non_ascii.as_str(),
            "e7d705a3286e19ea42f587b344ee6865",
            "t13d1516h2_002f,0035,009c_0005,000a",
        ] {
            assert!(
                Ja4Fingerprint::parse(value).is_err(),
                "should reject {value:?}"
            );
        }
    }

    #[test]
    fn ja4_runtime_mapping() {
        assert_eq!(
            CapturedJa4::from_runtime_tls(None),
            CapturedJa4::Unavailable(Ja4Unavailable::Missing)
        );
        assert_eq!(
            CapturedJa4::from_runtime_tls(Some(FOXIO_EXAMPLE)),
            CapturedJa4::Captured {
                fingerprint: Ja4Fingerprint::parse(FOXIO_EXAMPLE).expect("should accept JA4"),
                source: Ja4Source::RuntimeTls,
            }
        );
        assert_eq!(
            CapturedJa4::from_runtime_tls(Some("")),
            CapturedJa4::Unavailable(Ja4Unavailable::Missing)
        );
        assert_eq!(
            CapturedJa4::from_runtime_tls(Some("not-a-ja4")),
            CapturedJa4::Unavailable(Ja4Unavailable::Malformed)
        );
    }

    #[test]
    fn ja4_trusted_proxy_header_mapping() {
        let valid = HeaderValue::from_static(FOXIO_EXAMPLE);
        assert_eq!(
            CapturedJa4::from_trusted_proxy_header([]),
            CapturedJa4::Unavailable(Ja4Unavailable::Missing)
        );
        assert_eq!(
            CapturedJa4::from_trusted_proxy_header([&valid]),
            CapturedJa4::Captured {
                fingerprint: Ja4Fingerprint::parse(FOXIO_EXAMPLE).expect("should accept JA4"),
                source: Ja4Source::TrustedProxyHeader,
            }
        );
        let empty = HeaderValue::from_static("");
        assert_eq!(
            CapturedJa4::from_trusted_proxy_header([&empty]),
            CapturedJa4::Unavailable(Ja4Unavailable::Missing)
        );
        let invalid = HeaderValue::from_static("not-a-ja4");
        let non_utf8 = HeaderValue::from_bytes(b"t13d1516h2_8daaf6152771_e5627efa2a\xff\xff")
            .expect("should build opaque value");
        for fields in [
            vec![&valid, &valid],
            vec![&empty, &valid],
            vec![&invalid],
            vec![&non_utf8],
        ] {
            assert_eq!(
                CapturedJa4::from_trusted_proxy_header(fields),
                CapturedJa4::Unavailable(Ja4Unavailable::Malformed)
            );
        }
    }

    #[test]
    fn ja4_never_prints_fingerprint_or_input() {
        let captured = CapturedJa4::from_runtime_tls(Some(FOXIO_EXAMPLE));
        let output = format!("{captured:?}");
        assert!(!output.contains("8daaf6152771"));
        assert!(!output.contains("t13d1516h2"));
        assert!(output.contains("redacted"));
        let error = Ja4Fingerprint::parse("secret-input").expect_err("should reject");
        assert!(!format!("{error:?} {error}").contains("secret-input"));
    }
}
