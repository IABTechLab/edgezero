# Changelog

## Unreleased

### Changed

- KV writes with a TTL above the portable 365-day cap now return
  `KvError::TtlLimitExceeded { requested, maximum }` instead of
  `KvError::Validation`. Callers matching `Validation` for excessive TTLs must
  handle the new variant explicitly; existing catch-all branches still compile
  because `KvError` is non-exhaustive. The inclusive 60-second minimum and
  365-day maximum, rejection before backend writes, and HTTP 400 mapping are
  unchanged. Multi-year retention and configurable caps remain unsupported.
  See the [KV migration guidance](docs/guide/kv.md#retention-longer-than-one-year)
  for explicit retention-policy handling.
