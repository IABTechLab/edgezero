# Brotli Decoder Memory Accounting Audit

This audit owns `BROTLI_DECODER_FIXED_CHARGE_BYTES = 16,777,216`. It derives an
allocation-payload subtotal for the source-owned non-window storage in EdgeZero's pinned Brotli
response decoder. It does not claim an exact total-heap bound. The ring buffer's `2^WBITS` bytes
are excluded from the fixed term because `brotli_decoder_memory_charge` charges them
independently; the fixed term below includes the ring's write-ahead/dictionary slack and the
previous ring that stays live while the decoder regrows it.

The audit was repeated on 2026-12-09 with Rust 1.100.1 for the move from `brotli-decompressor`
`5.0.1` and `compression-codecs` `0.4.38` to the graph below. The subtotal rose from 3,442,530
to 13,610,932 bytes. The public charge still covers it and is unchanged.

It was repeated again on 2026-12-27 for the move to `async-compression` `0.4.55`,
`compression-codecs` `0.4.50` and `brotli` `9.1.6`. The subtotal is unchanged, because
`brotli-decompressor` and the allocator crates did not move. `brotli` 9.1.6 changes only
encoder and FFI code. `compression-codecs` 0.4.50 changes when its Brotli decoder reports
completion of a full output buffer, which allocates nothing.

## Audited Graph

| Package               | Version  | Registry checksum                                                  |
| --------------------- | -------- | ------------------------------------------------------------------ |
| `alloc-no-stdlib`     | `3.0.0`  | `c2fb6cfd47bf496ff64095c20eaba0c201404ee38714d4142fcfa1dc334fcc7a` |
| `alloc-stdlib`        | `0.3.0`  | `0b5c1865780388bfa186411ab5f247819487fc4864c6e9c3106611fa347586e1` |
| `async-compression`   | `0.4.55` | `3f5ec8acf5788853e6c93500e39eb1e2b92d86ea059aa070827f37eca6878f84` |
| `brotli`              | `9.1.6`  | `3f0a0059e8bade81e72d4f7f1c4a13f23b8463f325e2c847b0eb144fd795d8d2` |
| `brotli-decompressor` | `6.4.2`  | `968e28b51837a735d00f25c8d10cca6ab376cec4813a65bb8eab1bbce97502c2` |
| `compression-codecs`  | `0.4.50` | `ea223e3b7f359ac9545b6735b8440b0e870a1ce7ea92febf1a3f488c133d0f39` |
| `compression-core`    | `0.4.34` | `2ebdda89edc534bf8d5dd2857562633b6495557e5846552ade994b99ed13c36a` |

`compression-codecs` boxes one `brotli::BrotliState` and constructs it with
`BrotliState::new_strict` and the pinned `alloc-stdlib::StandardAlloc` for byte, `u32`, and
`HuffmanCode` storage. `StandardAlloc` allocates exactly the requested length. Every decoder
allocation below is made lazily by `BrotliDecompressStream`. The dictionary-attach APIs also
allocate, but the codec never calls them.

## Strict Window

`compression_codecs::BrotliDecoder::new()` now selects `new_strict`. That decoder rejects the
large-window extension (RFC 9841, first byte `0x11`) with
`BROTLI_DECODER_ERROR_FORMAT_WINDOW_BITS` before it allocates a ring or any Huffman storage. Every
stream that reaches those allocations therefore has WBITS of at most 24 and the RFC 7932 distance
alphabet. Both bounds are used below.

EdgeZero's prefix parser still recognizes the extension, so `max_brotli_window_bits` and
`max_decoder_bytes` are checked first and an over-limit window still fails with `BrotliWindow` or
`DecoderMemory`. A large-window stream within both limits now fails with `bad_gateway` reason
`Decode(Brotli)`. The previous codec used `BrotliState::new` and decoded it. Large windows are not
valid in the HTTP `br` coding, so EdgeZero keeps the strict decoder. Opting back in with
`new_with_large_window` would invalidate this audit: WBITS 30 makes the regrowth term `2^29` bytes
and the distance alphabet grows to 1,128 symbols.

## Bounds

- `DecodeVarLenUint8` produces at most 255 before the caller adds one, so every block-type count
  and Huffman-tree count is at most 256.
- `HuffmanCode` is `#[repr(C, align(4))]` and occupies four bytes.
- The context-map table is `BROTLI_HUFFMAN_MAX_SIZE_272 = 646` entries. Block-type trees take
  `3 * BROTLI_HUFFMAN_MAX_SIZE_258 = 3 * 632` entries and block-length trees
  `3 * BROTLI_HUFFMAN_MAX_SIZE_26 = 3 * 396`. These per-alphabet constants replace the single
  1,080-entry `BROTLI_HUFFMAN_MAX_TABLE_SIZE` the previous audit charged for every table.
- Tree groups size a table as `BrotliHuffmanMaxTableSize(alphabet) = alphabet + 376`: literal
  `256 -> 632`, insert-and-copy `704 -> 1080`, and distance `16 + 120 + (24 << 4) = 520 -> 896`
  (NPOSTFIX 3, NDIRECT 120, 24 distance bits).
- A group's code array is no longer allocated at `256 * 1080` up front. `init` reserves one
  worst-case table plus a typical size for the remaining trees. Before each tree,
  `ensure_codes_room` grows the array to `max(needed, len + len / 2)` and copies into it before
  freeing the old one. It grows only while `len < needed <= 256 * max`, so an array stays below
  `384 * max` entries and the array being replaced is below `256 * max`.
- Code arrays, tree index arrays, context maps, and context modes persist across metablocks and
  are reallocated only to grow. Index arrays, context maps, and context modes free the old
  allocation before allocating the new one.
- The ring buffer now starts at 1 KiB, or 32 bytes for a final metablock, and regrows to a power
  of two no larger than the window. `BrotliEnsureRingBuffer` allocates the new ring, copies, and
  then frees the old one. Regrowth from a non-empty ring jumps straight to the window once the
  target reaches half of it, but a first allocation can already be half the window. The previous
  ring is therefore at most `2^(WBITS - 1)`, or `2^23` bytes for the strict decoder. The previous
  decoder allocated the ring once.
- Each ring allocation carries `kRingBufferWriteAheadSlack = 542` (was 42) plus
  `kBrotliMaxDictionaryWordLength = 24` bytes.

The colocated core regression test checks the compiled state and code sizes, the public dictionary
word length, and EdgeZero's bridge-buffer size. The lockfile checksum gate protects private table,
parser, and ring-layout assumptions that cannot be imported as public constants.

## Audited Allocation-Payload Subtotal

| Allocation family                       |                              Maximum bytes |
| --------------------------------------- | -----------------------------------------: |
| Boxed `BrotliState` payload reserve     |                                     65,536 |
| Context-map Huffman table               |                          `646 * 4 = 2,584` |
| Block-type and block-length trees       |             `3 * (632 + 396) * 4 = 12,336` |
| Literal context modes                   |                                      `256` |
| Literal and distance context maps       |              `256 * 64 + 256 * 4 = 17,408` |
| Three Huffman-tree index arrays         |                      `3 * 256 * 4 = 3,072` |
| Three Huffman-tree code arrays          | `384 * (632 + 1080 + 896) * 4 = 4,005,888` |
| Code array being replaced during growth |               `256 * 1080 * 4 = 1,105,920` |
| EdgeZero decoder output buffer          |                                    `8,192` |
| Ring slack on the old and new ring      |                   `2 * (542 + 24) = 1,132` |
| Previous ring during regrowth           |                         `2^23 = 8,388,608` |
| **Source-audited payload subtotal**     |                             **13,610,932** |

The public 16,777,216-byte fixed charge therefore leaves 3,166,284 bytes within the accounting
reservation above the source-audited payload subtotal. That remainder is deliberately reserved
for async wrapper/generator/replay objects, collection capacity, allocator metadata, and
fragmentation, but this audit does not claim an exact upper bound for those terms. The charge is a
conservative policy reservation, not a complete RSS certificate. With the 32 MiB default
`max_decoder_bytes`, a 24-bit window is still accepted at exactly the limit.

A counting-allocator probe on Rust 1.100.1 (aarch64-apple-darwin, release build) decoded 12 MiB
of incompressible data written with a 24-bit window. Heap use peaked at 20,984,428 bytes, which
is 4,207,212 bytes above the window, because a 4 MiB ring stayed live while the decoder regrew to
16 MiB. The encoder chose those metablock sizes, so this is regression evidence, not the worst
case.

Encoded source chunks, decoded response retention, task stacks, adapter/SDK storage, and
provider-owned allocations are outside this decoder charge. Those terms are either separately
bounded or remain outside `outbound-complete-resource-accounting`, as documented in the
capability matrix.

## Change Gate

The dependency contract script pins every listed normal dependency, version, registry source, and
checksum in both workspace lockfiles. Any change to a pinned source, decoder construction path,
allocator, grammar limit, table-size constant, growth policy, or bridge buffer requires repeating
this source audit before retaining or changing the fixed charge. Allocation measurements may be
added as regression evidence, but they do not replace this source-level accounting proof.
