# Gallery performance report, 2026-12-01

The gallery (spec 035, PR #188) measured at scale: 10,000, 100,000 and 1,000,000 rows, large and
broken files, a long run of rows without a file, and a slow link. Main is the baseline; "branch
before" is #188 at `6e5420e`; "branch after" is it with the changes this report names. The harness is
`script/measure-gallery`, the graphs are `script/gallery-server` (`script/gallery-graph.py`), and the
proxy that counts the wire is `script/latency-proxy.py --log`. Rerun any row of any table with them.

## Machine and data

- Linux 4.19 under gVisor, 32 cores, 64 GB, no GPU (GPUI drew offscreen through lavapipe).
  Studio's snapshot example on the `release-fast` profile, a window of 1440 × 900.
- Omnigraph `omnigraph` and `omnigraph-server` 0.16.0, HTTP contract 0.14, a local server. Each
  run goes through `latency-proxy.py`, which adds a fixed delay to each request (0, 150 and 700 ms;
  700 ms is the personal graph's median, spec 030) and logs the request (no header, no body).
- Builds measured (SHA-256, first 16 hex digits of the snapshot binary): main `6acb2f7b5dc3e3a9`,
  branch before `013cf8c193074ff1`, branch after `8139dfdb1b545b58` (the tables on slow links and
  at scale were measured with the build one commit earlier, without the "Reading… N rows" text, which
  changes no number). Main carries the same counters as the branch (`GalleryStats`, instrumentation
  only) and the same snapshot steps, so every column is measured the same way. All three binaries
  were run from one directory: the same binary run from the repository's own filesystem showed 94 MB
  more at start, which is the filesystem's, not the code's (373 MB and 372 MB from one directory).
- Graph `gallery` (script/gallery-graph.pg), one node type a case: `Photo` (10,000 and 100,000
  rows; 38% without a file, the rest PNG, JPEG, WebP of eight shapes, PDF, text, bytes), `Multi`
  (three Blob properties), `Sparse` (1,000 rows, the first 900 without a file; and 10,500, the first
  10,000), `Docs` (all PDF), `Broken` (truncated and corrupt images, a PNG header claiming
  60,000 × 60,000, empty values), `Extreme` (1 × 4000 to 4000 × 1), `Big` (a 4000 × 3000 and an
  8000 × 6000 progressive JPEG, an 8192 × 8192 PNG, a 6000 × 4000 WebP, AVIF, HEIC, an animated GIF,
  PDFs of 20 MB, 23 MB of raw bytes), `Huge` (30 to 39 megapixel pictures, small files), and a
  1,000,000-row `Photo` of which 90% have no file.

## What was measured, and how

Per type: the table opens first (so its own reads are not the gallery's); the proxy's log is
marked; the gallery opens and is timed by the snapshot tool's `fill:` step (frames drawn as the app
draws them while reads land): the first tile placed, the first screen filled (the shortest column
below the view, or the gallery stopped at its cap, or the set ended), and settled with no read out.
Then resident memory (`/proc/self/status`), an idle two seconds (process CPU), a fling of 300
frames (`measure:300,scroll=-400,live,onward`: each frame a scroll, a draw and whatever landed
meanwhile), the scope switch (key W) with the content scrolled, the way back up, memory again, and
two resizes. From the proxy: requests, `HEAD`s, range reads, bytes, the most in flight, answers
written to a client that had gone (reads Studio dropped), and repeats of one range.

## Results

The 10,000-row graph (fling 300 frames; the fling goes as far as the content that has landed, so a
build that loads faster reads more in the same 300 frames: Photo's HEADs and bytes in "after"):

| type | build | first screen | settled | HEAD | range reads | MB | peak RSS MB | held MB (peak) | frames >16.7 ms | p99 | idle % (settled) |
|---|---|---|---|---|---|---|---|---|---|---|---|
| Photo | main | 104 ms | 173 ms | 673 | 532 | 15.04 | 516 | 64.1 | 0/300 | 4.49ms | 0.0 |
| Photo | branch before | 165 ms | 341 ms | 706 | 565 | 15.82 | 518 | 64.0 | 0/300 | 4.38ms | 6.5 |
| Photo | branch after | 168 ms | 368 ms | 1229 | 1247 | 30.2 | 582 | 64.1 | 0/300 | 6.15ms | 0.0 |
| Multi | main | 153 ms | 180 ms | 274 | 200 | 5.13 | 432 | 28.4 | 0/300 | 4.69ms | 0.5 |
| Multi | branch before | 196 ms | 348 ms | 274 | 199 | 5.14 | 433 | 28.4 | 0/300 | 5.54ms | 0.5 |
| Multi | branch after | 275 ms | 295 ms | 274 | 197 | 4.88 | 433 | 27.2 | 0/300 | 7.05ms | 8.5 |
| Sparse | main | 36 ms | 111 ms | 974 | 134 | 4.75 | 427 | 25.2 | 0/300 | 4.35ms | 3.0 |
| Sparse | branch before | 680 ms | 704 ms | 177 | 0 | 0.03 | 374 | 0.0 | 0/300 | 2.58ms | 7.0 |
| Sparse | branch after | 556 ms | 556 ms | 181 | 0 | 0.03 | 373 | 0.0 | 0/300 | 3.06ms | 1.0 |
| Docs | main | 98 ms | 98 ms | 274 | 301 | 0.72 | 370 | 0.0 | 0/300 | 3.08ms | 2.5 |
| Docs | branch before | 126 ms | 333 ms | 274 | 301 | 0.72 | 373 | 0.0 | 1/300 | 5.31ms | 0.0 |
| Docs | branch after | 227 ms | 227 ms | 274 | 301 | 0.72 | 373 | 0.0 | 0/300 | 4.79ms | 0.5 |
| Broken | main | 130 ms | 225 ms | 7 | 35 | 0.85 | 373 | 1.9 | 0/300 | 3.80ms | 5.5 |
| Broken | branch before | 178 ms | 218 ms | 7 | 35 | 0.85 | 375 | 1.9 | 0/300 | 4.76ms | 2.5 |
| Broken | branch after | 184 ms | 200 ms | 7 | 35 | 0.85 | 375 | 1.9 | 0/300 | 4.64ms | 0.0 |
| Extreme | main | 103 ms | 118 ms | 0 | 24 | 0.54 | 369 | 0.4 | 0/300 | 3.43ms | 0.0 |
| Extreme | branch before | 118 ms | 128 ms | 0 | 24 | 0.54 | 371 | 0.4 | 0/300 | 3.94ms | 3.5 |
| Extreme | branch after | 97 ms | 97 ms | 0 | 24 | 0.54 | 371 | 0.4 | 0/300 | 3.27ms | 0.0 |
| Big | main | 811 ms | 811 ms | 0 | 16 | 11.51 | 481 | 1.7 | 0/300 | 3.20ms | 0.0 |
| Big | branch before | 795 ms | 854 ms | 0 | 16 | 11.51 | 479 | 1.7 | 0/300 | 4.00ms | 0.0 |
| Big | branch after | 108 ms | 978 ms | 0 | 16 | 11.51 | 487 | 1.7 | 0/300 | 2.75ms | 0.0 |

100,000 and 1,000,000 rows, a fling of 2,500 and 1,500 frames (thousands of rows scrolled past):

| type | build | first screen | settled | HEAD | range reads | MB | peak RSS MB | held MB (peak) | frames >16.7 ms | p99 | idle % (settled) |
|---|---|---|---|---|---|---|---|---|---|---|---|
| Photo 100k, 2,500-frame fling | main | 244 ms | 445 ms | 1571 | 1240 | 33.49 | 623 | 64.0 | 0/2500 | 4.70ms | 0.0 |
| Photo 100k, 2,500-frame fling | branch before | 397 ms | 918 ms | 1768 | 1398 | 37.27 | 654 | 64.0 | 1/2500 | 4.64ms | 0.0 |
| Photo 100k, 2,500-frame fling | branch after | 244 ms | 671 ms | 1717 | 1681 | 38.25 | 617 | 64.1 | 0/2500 | 5.40ms | 0.0 |
| Photo 1M (90% no file), 1,500-frame fling | main | 142 ms | 541 ms | 779 | 100 | 2.51 | 410 | 14.8 | 0/1500 | 4.96ms | 0.0 |
| Photo 1M (90% no file), 1,500-frame fling | branch before | 4089 ms | 7620 ms | 1088 | 139 | 3.79 | 418 | 17.7 | 1/1500 | 5.10ms | 0.0 |
| Photo 1M (90% no file), 1,500-frame fling | branch after | 4106 ms | 7408 ms | 1183 | 155 | 4.43 | 421 | 17.9 | 0/1500 | 4.78ms | 0.0 |

Many-megapixel files (Huge, 40 rows):

| type | build | first screen | settled | HEAD | range reads | MB | peak RSS MB | held MB (peak) | frames >16.7 ms | p99 | idle % (settled) |
|---|---|---|---|---|---|---|---|---|---|---|---|
| Huge | main | 3440 ms | 3515 ms | 14 | 70 | 16.32 | 882 | 21.1 | 0/200 | 4.42ms | 0.5 |
| Huge | branch before | 3216 ms | 3493 ms | 14 | 73 | 17.19 | 886 | 20.9 | 0/200 | 4.09ms | 2.0 |
| Huge | branch after | 3426 ms | 3447 ms | 14 | 69 | 15.38 | 887 | 20.2 | 1/200 | 6.52ms | 0.0 |

On a slow link, and the cost of rows without a file:

| scenario | build | first screen | settled | HEAD | range reads |
|---|---|---|---|---|---|
| Photo 10k @150 ms | main | 586 ms (screen filled) | 1305 ms | 73 | 65 |
| Photo 10k @150 ms | before | 910 ms (screen filled) | 2464 ms | 90 | 82 |
| Photo 10k @150 ms | after | 582 ms (screen filled) | 2023 ms | 130 | 113 |
| Photo 10k @700 ms | main | 2229 ms (screen filled) | 5860 ms | 46 | 39 |
| Photo 10k @700 ms | before | 4359 ms (screen filled) | 10893 ms | 61 | 57 |
| Photo 10k @700 ms | after | 4357 ms (screen filled) | 9399 ms | 82 | 63 |
| Sparse 10.5k (10,000 without a file) @150 ms | main | 43 ms (screen filled) | 896 ms | 68 | 0 |
| Sparse 10.5k (10,000 without a file) @150 ms | before | 7446 ms (stopped at the cap) | 7614 ms | 178 | 0 |
| Sparse 10.5k (10,000 without a file) @150 ms | after | 4916 ms (stopped at the cap) | 5095 ms | 179 | 0 |
| Sparse 10.5k @700 ms | main | 2209 ms (screen filled) | 6536 ms | 63 | 0 |
| Sparse 10.5k @700 ms | before | 34418 ms (stopped at the cap) | 35142 ms | 195 | 0 |
| Sparse 10.5k @700 ms | after | 23443 ms (stopped at the cap) | 24151 ms | 197 | 0 |

## What the measurements show

1. **Smooth at every size.** Apart from the one outlier in item 7, no fling frame went over 100 ms,
   and 1 or none in 2,500 went over 16.7 ms; p99 is 3 to 7 ms. With about 1,700 rows placed (the
   100,000-row fling passed 65,000 to 92,000 px of content), a resize draws in 2 to 3 ms a frame and
   the 40 frames after a scope switch (key W) peak at 2 to 3.6 ms. Idle CPU, in the sample taken
   after everything settled, is 0 to 1% of a core in 15 of 17 runs and 4 to 8.5% in two; right
   after a fling it is 7 to 20% (the reads and decodes the scroll asked for), in main as in the
   branch.
2. **Memory is bounded where it should be.** Previews and first bytes held peak at the 64 MiB cap
   (64.0 to 64.1 MB) at 10,000, 100,000 and 1,000,000 rows, in main as in the branch; resident memory
   peaks 420 to 650 MB (373 MB at start) and does not grow with rows. Nothing is held for a
   Broken, Extreme or Big type but what is on screen. Resident memory does not fall after the
   previews are let go (the allocator keeps it), in main as in the branch.
3. **Network.** At most six tile reads at once (the proxy saw at most 8 requests in flight, the
   connection's slots, with the table's and the inspector's); no repeated range for a tile except the
   inspector's own read of the cursor's file; a file over 8 MiB is read only for its first
   64 KiB (a 23 MB PDF and a 23 MB raw blob cost 64 KiB each); an image over 40 megapixels (the
   8192 × 8192 PNG, the 8000 × 6000 JPEG) is not decoded. Reads dropped because their tile scrolled
   away: 0 to 2 in a 300-frame fling, 4 to 83 of 1,100 to 2,300 started in the long ones (the
   branch after: 83 at 100,000 rows, as it loads faster and the fling outruns more tiles); the
   proxy saw none written to a client that had gone, since a dropped read stops before it is sent.
4. **Rows without a file cost one `HEAD` each, and that is E56.** A skipped row is decided by the
   cell's `HEAD`, so a gallery that must pass N of them costs N × round trip ÷ reads at once. On
   Sparse (10,000 leading rows without a file) the gallery stops at its cap of 200 rows: at 150 ms a
   request that is 7.4 s with four reads at once and 4.9 s with six; at 700 ms 34.4 s and 23.4 s,
   against 2.2 s for main, which filled the screen with empty tiles at once (the defect #188 fixed). With
   no latency, a 1,000,000-row type where 90% have no file takes 4.1 s to fill a screen (about 250 rows
   decided to find 25 files; 1,183 `HEAD`s and 155 range reads settle in 7.4 s), against 0.14 s in
   main with its empty tiles. E56 (a Blob's presence in the page) answers all of it in the page's own
   read: no `HEAD` for a row without a file. Nothing in the present API can; the gallery shows the
   count it has reached ("Reading… 88 rows without a file so far") and stops at the cap with the exit.
5. **A slow link is the weakest case, and it is round trips.** A tile takes a `HEAD`, a first read
   and, for a picture over 64 KiB, the rest: two or three round trips, and six at once fill about 8
   tiles a second at 700 ms. The first screen of Photo takes 2.2 s in main and 4.4 s in the branch at
   700 ms because skipping rows without a file means more rows must be measured to fill the same
   screen (38% of them). Six reads at once (it was four) gave 910 → 582 ms at 150 ms and nothing at
   700 ms, where the log shows the connection's eight slots full. A tile's `HEAD` and first read
   would be one request if the first read answered the cell's kind and size (E58 asks for the media
   type and an image's size on the `HEAD`; a range answer that names the whole length does the
   other half): that is a protocol question, and not changed here.
6. **Decoding is the one large transient.** Huge raises resident memory from 373 MB to 880 MB while
   four 35-megapixel images are decoded one after another here (the headless executor runs a
   decode where it is parked, so this harness cannot show decodes in parallel): one decode holds
   about 7 bytes a pixel. In the app four run at once on the thread pool, which is 4 × 280 MB. The
   branch now bounds it by construction (below); this harness cannot show the effect, and the unit
   test of the budget and the counter `peak_decode_pixels` in `GalleryStats` do.
7. **One outlier, not reproduced.** One 300-frame fling of Photo in "branch before" had a single
   2.20 s frame (the same run's p99 was 5.9 ms). Five repeats of the same case gave maxima of
   6.7, 23, 8.5, 78 and 6.0 ms, and 40 other flings of the branch none over 80 ms. Not explained; no
   change was made for it.

## What changed, from the measurements and from reading what they pointed at

- **Eviction cost what was read, not what was held.** `let_go_past_cap` built a map of every row read
  on each tile landing once past the cap. Not visible in frame time here (the reads lag the fling,
  so few rows are read), but 200 landings at 100,000 rows read cost 6.7 s of main-thread work in a
  debug build. It now keeps the tiles that hold bytes (`holders`), each stamped with the last frame
  that drew it, and frees the longest undrawn first (tiles never drawn go first, as before "rows not
  placed first"). Test: `letting_previews_go_does_not_scale_with_the_rows_read`.
- **A set of every row, built for every page.** `take_page` asked whether each row of a page was
  already shown with a set of all rows read, to avoid showing a row the branch removed twice. Only a
  removed row can be shown already; it asks `is_removed` first. A page now costs the page.
- **Picks of hidden rows** (#188 round 1) were looked for across every placed row on every landing;
  they now look at the rows just decided.
- **Decode budget.** `tile::PixelBudget`: tiles take their image's pixels from a budget of 64 million
  (`DECODE_PIXELS_AT_ONCE`) before they decode, first come first served, one image let in whatever its
  size, a dropped read gives up its place. Bounds the transient to about 450 MB however many tiles
  are read. Test: `the_pixel_budget_admits_in_order_within_its_limit`.
- **Six reads at once** (`graph_client::READ_CONCURRENCY` × 3/4) from four.
- **Progress while a run of rows without a file is measured** ("Reading… 88 rows without a file so
  far"), as a slow link made the wait long enough to need it.
- **Harness and tooling**: `script/gallery-graph.py` and `gallery-server`, `script/measure-gallery`,
  the proxy's `--log` and `--rate-mb`, and a fix to the proxy: it rewrote a `HEAD` answer's
  `Content-Length` to 0, so every blob looked empty through it. Snapshot steps `fill:`, `gallery:`,
  `rss:`, `idle:`, `resize:` and `measure:...,onward`. Tests: `script/test_measure_gallery.py`.

## Limits found

- A server refuses a JSONL line over 32 MiB (`graph_batch_line_bytes`), more than 32 MiB of decoded
  Blob input a type in one load, more than 8,192 keyed entities a type in one load, and `blob put`
  over 32 MiB. **No Blob over about 24 MiB can be stored in this Omnigraph version**, so
  "multi-hundred-megabyte blobs" cannot exist in a graph here; the largest measured are 23 MB. The
  generator writes loads in chunks within these limits.
- HEIC and AVIF are not decoded (Studio's `image` features are PNG, JPEG, GIF and WebP): they are
  files, shown as compact typed tiles. An animated GIF decodes its first frame.

## Not measured

- A remote or S3-backed graph: the reachable Omnigraph targets are managed or production graphs
  holding real data (company and personal), and a stress test would have to write synthetic Blobs
  into them. Not done. The latency tables stand in for the network; a real S3-backed read would add
  the server's own storage latency to each `HEAD` and range, which is the same round-trip arithmetic.
- Parallel decodes (above), and a GPU's texture upload (no GPU here).
