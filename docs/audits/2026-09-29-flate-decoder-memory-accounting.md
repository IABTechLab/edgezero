# Flate Decoder Memory Accounting

This audit pins the flate decoder graph used by `edgezero-core` for HTTP
`deflate` and gzip response decoding. The audited graph is locked to:

- `async-compression 0.4.55`
- `compression-codecs 0.4.50`
- `compression-core 0.4.34`
- `flate2 1.2.0` with the Rust backend
- `miniz_oxide 0.9.1`
- `adler2 2.0.1`, `crc32fast 1.5.6`, and `simd-adler32 0.3.10`

The lockfile versions, registry source, checksums, metadata graph, and direct
normal dependencies are enforced by `scripts/test_integration.sh check dependencies`
for the root, excluded `examples/app-demo` and reusable-fixture workspaces. Both
decoder contracts share one metadata snapshot per workspace.

The audit was repeated on 2026-12-09 with Rust 1.100.1 for the move from
`async-compression 0.4.43`, `compression-codecs 0.4.38`, `compression-core 0.4.32`,
`flate2 1.1.9`, `miniz_oxide 0.8.9`, `crc32fast 1.5.0`, and `simd-adler32 0.3.9`.
The audited values are unchanged. `miniz_oxide` still boxes one `InflateState`, which is
43,296 bytes on 64-bit targets. The `compression-codecs` flate decoder is unchanged, and the
gzip header parser only rejects a bad magic prefix earlier, without allocating. The gzip and
zlib codec wrappers are 96 and 32 bytes. `flate2`'s default `runtime_detection` feature names
`zlib-rs?/std`, so the lockfiles record `zlib-rs 0.6.9`, but no workspace enables
`flate2/zlib-rs` and `cargo tree -i zlib-rs` is empty. The backend is still `miniz_oxide`.

It was repeated again on 2026-12-27 for the move to `async-compression 0.4.55`,
`compression-codecs 0.4.50` and `flate2 1.2.0`. The audited values are unchanged, because
`miniz_oxide` and `compression-core` did not move. `flate2` 1.2.0 adds an opt-in `sirocco`
backend and an input-drain path that only a backend reporting `can_read_without_input` takes;
the `miniz_oxide` backend keeps the default `false`. The gzip header parser now also rejects
reserved FLG bits, still without allocating. `runtime_detection` now also names
`sirocco?/std`. Every lockfile but the harness's now records `zlib-rs 0.6.10`, `sirocco 0.4.3`
and `adler32furious 0.1.2`, but no workspace enables `flate2/zlib-rs` or `flate2/sirocco`, and
`cargo tree -i zlib-rs` and `cargo tree -i sirocco` are empty on every target.

## Charge

The 64 KiB reserve for the pinned `miniz_oxide` inflate state includes its
embedded 32 KiB sliding window. The codec wrapper reserve is 4 KiB and the shared
EdgeZero stream output buffer is 8 KiB. The reserved source subtotal is therefore
77,824 bytes before allocator metadata, fragmentation, task stacks, and host
buffers. `FLATE_DECODER_FIXED_CHARGE_BYTES` is pinned to 1 MiB, giving approximately
13.47x headroom over that subtotal while keeping the public policy uniform
for Brotli, gzip, and deflate.

The charge is a conservative guest-visible policy reservation, not a claim
about total process RSS. The documented outbound memory model continues to
exclude allocator metadata, fragmentation, adapter/SDK buffers, source-owned
chunks, output/body buffers, task stacks, and provider host allocations.
Those exclusions are why complete resource accounting remains a separate
capability.

Any dependency upgrade must repeat this audit, update the exact pins and
checksum contract, and re-evaluate the fixed charge before it is merged.
