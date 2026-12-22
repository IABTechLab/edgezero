# Per-request outbound destination filtering on Axum

[EdgeZero #612](https://github.com/IABTechLab/edgezero/issues/612) defines the
request policy. Applications can opt in when a URL comes from an untrusted
source. Other requests can continue to reach private origins.

## Request and error contract

- `OutboundRequest::require_public_destination()` selects the policy for
  one request. The default is false. The option survives conversion to and
  from request parts and is available to adapter preflight and dispatch.
- `HttpClient`'s prepared redirect replay copies the option into each hop.
  Callers that construct a hop or return a replacement request set the option
  on that request too. The DNS and literal rules apply independently at each
  dispatch.
- Core exposes `is_non_public_ip(IpAddr) -> bool`. It returns true for IPv4
  loopback, RFC 1918 private space, link-local, `0.0.0.0/8`,
  `100.64.0.0/10` and `255.255.255.255`. It also returns true for IPv6
  loopback, unspecified, `fc00::/7` and `fe80::/10`. IPv4-mapped IPv6 uses
  the IPv4 rule. Every other address passes this predicate. This matches the
  [Trusted Server decision](https://github.com/IABTechLab/trusted-server/blob/2964150ddc982e4b92142a9d5ae337eb48845681/docs/superpowers/specs/2026-12-15-1855-proxy-resolved-address-filtering-design.md).
  Other IPv6 forms that embed an IPv4 address, such as NAT64
  (`64:ff9b::/96`, `64:ff9b:1::/48`), IPv4-compatible and 6to4
  (`2002::/16`) addresses, are judged as IPv6 and pass. Behind DNS64/NAT64
  a NAT64 address can reach private IPv4 space through the translator;
  extending the set would change the shared Trusted Server decision.
- A blocked literal or a resolution whose addresses are all refused yields
  `EdgeError::OutboundDestinationRefused`. It has kind
  `outbound_destination_refused`, status 403 and a fixed display message.
  The variant holds no URL, IP address or underlying transport error. DNS,
  connect and timeout failures retain their existing classifications.

## Axum transport

The Axum outbound implementation on `main` at `4a8f9d391` matches
`v1.0.0` byte for byte. [#527](https://github.com/IABTechLab/edgezero/issues/527)
is open. Its proposed pattern of a cached alternate client selected per
request applies here. The new client is initialized on first use and shared
across clones of the outbound client. Its pool is separate from the existing
shared client, which continues serving requests with the option off.
Filtered client initialization failures fail the opted-in request.

The filtered client has the same redirect, retry and decoding settings as the
shared client, plus `.no_proxy()` and a custom resolver. The existing shared
builder stays byte for byte as it is. The resolver delegates
to the existing Hyper GAI system resolver via the adapter's current
dependencies. It preserves order and returns only allowed addresses. An
all-refused answer produces a private error marker that the Axum send path
maps to the public refusal variant through the error source chain. An empty
answer with no addresses to filter remains a resolution failure. The filtered
client uses no fixed DNS overrides.

Before dispatch Axum also checks IP literals in the normalized reqwest URL
and passes that URL to reqwest. This covers the URL representation the
connector actually sees. Literal refusals can occur before collecting the
request body.

The lockfile at the `4a8f9d391` baseline pinned reqwest 0.13.4 and
hyper-util 0.1.20. The implementation's lockfile resolves reqwest 0.13.5 and
hyper-util 0.1.22, and the connector behavior below holds for both pairs.
The reqwest connector intercepts proxied requests before
connecting to the origin. For an HTTP proxy the transport dials the proxy.
For HTTPS it opens a tunnel through the proxy. Disabling proxies on the
filtered client keeps origin resolution in the connector. The
hyper-util connector uses literal IPs directly. For names it gets its
candidate addresses from the installed resolver and only changes the port.
It partitions those candidates by family when racing or falling back between
IPv4 and IPv6. Each connection attempt uses a candidate from that list.

## Adapter behavior

| Capability                    | Axum   | Cloudflare  | Fastly      | Spin        |
| ----------------------------- | ------ | ----------- | ----------- | ----------- |
| `outbound-public-destination` | Native | Unsupported | Unsupported | Unsupported |

Fastly, Cloudflare and Spin receive no resolved destination address at the
guest outbound boundary. Their existing supported-option checks reject an
opted-in request before I/O with `not_implemented` (501). The capability is
available in the manifest and reported by the adapters. The outbound guide,
capability matrix and docs contract describe the same behavior.

The capability matrix describes EdgeZero's built-in clients. A service can
provide its own `HttpClient` implementation through app state. That provider
owns connection establishment and must enforce or reject the option. The
Axum adapter's filtered transport applies when the service uses its built-in
client.

Self-hosted Spin 4.1.0 supports `block_networks` under
`[outbound_networking]` in its host runtime configuration. That host setting
has its own address rules and applies independently of the request option.
[Spin 4.1.0 runtime configuration source](https://github.com/spinframework/spin/blob/v4.1.0/crates/factor-outbound-networking/src/runtime_config/spin.rs)

## Verification

- Cover address-range boundaries, both mapped address outcomes, the default,
  request parts round trips and redirect replay.
- Exercise Axum through the normal outbound API. Use local TCP witnesses
  for refused destinations and successful unflagged controls, including
  `localhost`, loopback literals and a fictional name supplied by a test
  resolver with multiple refused records. Exercise other refused literals
  before any dial can occur. A deterministic mixed IPv4/IPv6 resolver test
  checks that the returned candidate set preserves allowed records in order.
  The pinned connector source establishes that both family fallback paths
  consume that set. These local tests make no connection to a public address.
- Isolate proxy environment variables in child processes and cover
  `HTTP_PROXY`, `HTTPS_PROXY` and `ALL_PROXY` independently. A recording local
  proxy witnesses the unflagged requests, including controls for literal
  addresses that cannot portably be bound on loopback. The proxy responds
  locally and makes no upstream connection. For a flagged hostname the test
  must reach the filtered resolver and record zero proxy connections.
- Assert refusal status, kind and URL-free display and debug output. Use
  controlled DNS, connect and timeout failures to check distinct outcomes.
- Combine a synthetic allowed first-hop redirect response with a real Axum
  second-hop refusal so the redirect test requires no external listener.
- Assert Fastly, Cloudflare and Spin reject the option in preflight before
  any provider send.
- Run the repository's local CI gates, including the full test script,
  capability and docs contract checks, and the documented WASM checks.

Trusted Server adoption is a separate change after its EdgeZero repin.
