# Adapter delivery compression

[EdgeZero #362](https://github.com/IABTechLab/edgezero/issues/362) enables applications
to choose identity output before encoding and explicitly request platform compression.
[Trusted Server #884](https://github.com/IABTechLab/trusted-server/pull/884) is the first
consumer. See the [Fastly guide](../../guide/adapters/fastly.md#delivery-compression)
and [verification plan](../plans/2026-11-02-362-delivery-compression.md).

```mermaid
flowchart TD
    A[Fastly converts the request head] --> B[Application checks capability and reader preferences]
    B -->|No offload| C[Existing encoding or passthrough]
    B -->|Offload| D[Install final identity bytes or lazy stream]
    D --> E[Mark response and apply late header and privacy effects]
    E --> F{Who sends?}
    F -->|Adapter| G[Clear stale encoding and length before core framing]
    G --> H[Apply synthesized headers and strip hop-by-hop fields]
    H --> I[Finalize compression headers without polling the body]
    F -->|Native sender| I
    I --> J[Send buffered or streaming response]
    J --> K[Fastly negotiates delivery with the original client]
```

## Portable contract

`DeliveryCompressionSupport::from_request` reads a typed request extension. A missing
extension means `Unavailable`, including on Axum, Cloudflare and Spin. Fastly sets
`GzipBrotli` in the shared request-head conversion used by both managed dispatch and
`into_core_request`. Neither request headers nor a preparation hook's scratch extensions
select the adapter's capability.

`mark_identity_response` attaches an opaque `DeliveryCompressionIntent` only when
support is available and `Content-Encoding` is absent or a single case-insensitive
`identity` value. Errors leave the response unchanged. The marker survives header
edits and response reconstruction through parts. It asserts, but cannot prove, that
the installed output produces identity bytes. Before replacing or re-encoding the
representation, remove the marker. Never remove a coding label from compressed bytes
to obtain a successful mark.

Applications own eligibility, privacy, rewriting, reader negotiation and fallback.
The capability is not an instruction to fetch identity from an origin, offload deflate,
or perform transformations on ranges. No publisher settings, codecs, body reads,
dependencies, or new policy hooks are required.

## Fastly send ordering

A finalizer only at the commit boundary is too late: a stale length can reject a
buffer or limit a stream during framing. Finalizing everything before framing is
also wrong: synthesized headers can still add a validator or variation, and
`Connection` can nominate the hint or variation for removal.

Managed senders clear stale coding and length on marked responses before
`ResponseEgressEnvelope::begin`. Synthesized fields cannot reintroduce either.
After normalization the shared `finalize_response` sees the actual end-to-end
fields, before Fastly splits the response. Native senders call that same helper
after their own final header mutations. It is idempotent and does not poll the
body. Fallback responses do not inherit intent. Existing suppression, deadlines,
source errors and commitment reporting remain adapter-owned. Both steps decline
offload for a `206` or any `Content-Range` response, whose offsets describe the
identity bytes: the response loses the intent and keeps its headers. A
synthesized `Content-Range` added after the first step still declines the hint.

The helper sets `X-Compress-Hint: on` and appends `Vary: Accept-Encoding` only
when not covered by an existing token or wildcard in any field. It preserves
cookies, privacy directives and other end-to-end headers. Unmarked responses,
including manually hinted or already encoded responses, are not modified by
this feature.

[Fastly preserves ETags](https://www.fastly.com/documentation/reference/http/http-headers/X-Compress-Hint/).
The guest cannot know the final coding or generate separate strong validators.
As required for shared validators by [RFC 9110 §8.8](https://www.rfc-editor.org/rfc/rfc9110.html#section-8.8),
marked responses use a weak tag even when delivered as identity. Preserve a valid
weak tag, weaken a valid strong tag without interpreting its opaque bytes, omit
invalid or duplicate fields, and do not invent a missing tag. A content rewrite
must invalidate stale origin validators independently of compression.
