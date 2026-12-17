//! Shared bounded socket-peer networks for forwarding and protected Geo admission.
use crate::trusted_proxy::ProxyTrustConfigError;
use ipnet::{IpNet, Ipv4Net};
use std::net::{IpAddr, Ipv6Addr};
const MAX_BYTES: usize = 0x4000;
pub(crate) const MAX_NETWORKS: usize = 256;

#[derive(Clone, Default, Eq, PartialEq)]
pub(crate) struct PeerNetworks(Vec<IpNet>);
impl PeerNetworks {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }
    pub(crate) fn new<I, S>(networks: I) -> Result<Self, ProxyTrustConfigError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut normalized = Vec::new();
        let mut bytes = 0_usize;
        for (index, entry) in networks.into_iter().enumerate() {
            if index >= MAX_NETWORKS {
                return Err(ProxyTrustConfigError);
            }
            let raw = entry.as_ref();
            bytes = bytes
                .checked_add(raw.len())
                .and_then(|size| size.checked_add(usize::from(index != 0)))
                .filter(|size| *size <= MAX_BYTES)
                .ok_or(ProxyTrustConfigError)?;
            if raw
                .bytes()
                .any(|byte| byte.is_ascii_control() && byte != b'\t')
            {
                return Err(ProxyTrustConfigError);
            }
            let literal = raw.trim_matches([' ', '\t']);
            let parsed = literal
                .parse::<IpNet>()
                .or_else(|_error| literal.parse::<IpAddr>().map(IpNet::from))
                .map_err(|_error| ProxyTrustConfigError)?;
            let network = normalize_network(parsed)?;
            if !normalized.contains(&network) {
                normalized.push(network);
            }
        }
        // IPv6 cannot cover the whole family after `normalize_network` excludes
        // the mapped IPv4 range. Check aggregate coverage on the IPv4 side.
        if covers_ipv4(&normalized) {
            return Err(ProxyTrustConfigError);
        }
        Ok(Self(normalized))
    }
    pub(crate) fn trusts(&self, address: IpAddr) -> bool {
        let canonical = canonical_ip(address);
        self.0.iter().any(|network| network.contains(&canonical))
    }
}
pub(crate) fn canonical_ip(address: IpAddr) -> IpAddr {
    match address {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4),
        IpAddr::V4(v4) => IpAddr::V4(v4),
    }
}

fn normalize_network(network: IpNet) -> Result<IpNet, ProxyTrustConfigError> {
    let truncated = network.trunc();
    if truncated.prefix_len() == 0 {
        return Err(ProxyTrustConfigError);
    }
    if let IpNet::V6(v6) = truncated {
        let mapped_start = Ipv6Addr::from(0xffff_u128 << 32_u32);
        if v6.prefix_len() < 96 && v6.contains(&mapped_start) {
            // A shorter overlapping prefix contains every mapped IPv4 address.
            return Err(ProxyTrustConfigError);
        }
        if let Some(v4) = v6.network().to_ipv4_mapped() {
            let prefix = v6
                .prefix_len()
                .checked_sub(96)
                .ok_or(ProxyTrustConfigError)?;
            if prefix == 0 {
                return Err(ProxyTrustConfigError);
            }
            return Ipv4Net::new(v4, prefix)
                .map(IpNet::V4)
                .map_err(|_error| ProxyTrustConfigError);
        }
    }
    Ok(truncated)
}

#[expect(
    clippy::arithmetic_side_effects,
    reason = "the maximum endpoint returns before end + 1"
)]
fn covers_ipv4(networks: &[IpNet]) -> bool {
    let mut intervals: Vec<(u32, u32)> = networks
        .iter()
        .filter_map(|network| match network {
            IpNet::V4(v4) => Some((u32::from(v4.network()), u32::from(v4.broadcast()))),
            IpNet::V6(_) => None,
        })
        .collect();
    intervals.sort_unstable();
    let mut next = 0;
    for (start, end) in intervals {
        if start > next {
            return false;
        }
        if end == u32::MAX {
            return true;
        }
        next = next.max(end + 1);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn family_interval_merging_checks_maximum_endpoints() {
        assert!(!covers_ipv4(&[
            "0.0.0.0/1".parse().unwrap(),
            "192.0.0.0/2".parse().unwrap()
        ]));
    }
}
