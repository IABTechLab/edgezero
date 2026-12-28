use edgezero_core::{EdgeError, is_non_public_ip};
use hyper_util::client::legacy::connect::dns::GaiResolver;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::{Client, Url};
use std::error::Error as _;
use std::io;
use std::net::IpAddr;
use tower::Service as _;

#[derive(Debug, thiserror::Error)]
#[error("outbound destination refused")]
struct DestinationRefused;

struct SystemResolver;

impl Resolve for SystemResolver {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let addresses = GaiResolver::new().call(name.as_str().parse()?).await?;
            let result: Addrs = Box::new(addresses);
            Ok(result)
        })
    }
}

struct PublicResolver<R>(R);

impl<R: Resolve> Resolve for PublicResolver<R> {
    fn resolve(&self, name: Name) -> Resolving {
        let resolution = self.0.resolve(name);
        Box::pin(async move {
            let mut addresses = resolution.await?.peekable();
            if addresses.peek().is_none() {
                return Err(io::Error::other("no socket addresses resolved").into());
            }
            let mut allowed = addresses
                .filter(|address| !is_non_public_ip(address.ip()))
                .peekable();
            if allowed.peek().is_none() {
                return Err(DestinationRefused.into());
            }
            let result: Addrs = Box::new(allowed);
            Ok(result)
        })
    }
}

pub(super) fn try_transport() -> Result<Client, reqwest::Error> {
    transport(SystemResolver)
}

#[expect(
    clippy::absolute_paths,
    reason = "keep the no-retry policy explicit as on the shared transport"
)]
fn transport(resolver: impl Resolve + 'static) -> Result<Client, reqwest::Error> {
    Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .no_brotli()
        .no_deflate()
        .no_gzip()
        .no_zstd()
        .no_proxy()
        .dns_resolver(PublicResolver(resolver))
        .build()
}

pub(super) fn check_url(raw: &str) -> Result<Url, EdgeError> {
    let url = Url::parse(raw).map_err(|_error| EdgeError::bad_request("invalid outbound URL"))?;
    if let Some(host) = url.host_str() {
        let literal = host
            .strip_prefix('[')
            .and_then(|inner| inner.strip_suffix(']'))
            .unwrap_or(host);
        if literal.parse::<IpAddr>().is_ok_and(is_non_public_ip) {
            return Err(EdgeError::OutboundDestinationRefused);
        }
    }
    Ok(url)
}

pub(super) fn is_refusal(error: &reqwest::Error) -> bool {
    let mut source = error.source();
    for _ in 0_u8..32 {
        let Some(cause) = source else {
            break;
        };
        if cause.is::<DestinationRefused>() {
            return true;
        }
        source = cause.source();
    }
    false
}

#[cfg(test)]
mod tests;
