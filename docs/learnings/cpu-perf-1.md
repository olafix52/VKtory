# cpu-perf-1: where a frame's time goes on vkback, per thread and per chain (2026-11-28)

Branch `greenfield/cpu-perf-1` (worktree <checkout>) on `greenfield/vkback-fix-2` 5a5cfd99,
not merged. Runs, tools and the hand-off: <scratch>/cpu-perf-1/ (HANDOFF.md). Earlier perf work:
perf-spikes.md (hand-offs 1-11), gpu-time.md, vkback-live-cpu.md.

## Current state

- **The settled prison cell is not CPU-bound alone. The GPU is busy 42-43 ms of a ~59 ms frame (69-76 %)**, in all
  11 runs, on main, on fix-2 and on this branch. *Solid* (two measures agree: sysfs `gpu_busy_percent` over the last
  15 s, and the union of the lat trace's timestamp pairs). **Correction:** the "GPU busy ~38 %" this task started
  from is the mean of validate2/n3's whole run, loading screen included.
- **A frame is a serial chain, not one busy thread.** The title sends a frame's work within ~20 ms and then waits;
  the renderer works 40-49 ms without a gap on it; the GPU runs one ~40 ms burst that starts ~25-30 ms after the
  renderer began the frame (the first submissions carry almost no GPU work) and ends ~20 ms into the next frame.
  The median frame is 56.3-57.7 ms in every arm of every build; only the tail moves.
- **Cutting one thread's time alone does not move the frame rate** (third time measured: perf-9, rec-par, here):
  renderer -6 ms a present gave 0 fps (ABBA 1); the submission thread -19 ms a present on top of it gave 0 fps
  (c1, one run). All three
  changes together: in the cell 57.7 and 58.2 ms a frame against 60.0 and 60.8 inside ABBA 2, but *not separated*
  over the day (new 57.7-62.0 in five arms, base 57.6-60.8 in four; the median does not move); on the boat's deck 45.4 and 45.8 against 48.9 and 48.1
  (ABBA 3: 21.9 against 20.6 fps, the median moves too, 44.4-45.0 against 46.9-47.4). The deck is the scene where
  the renderer was the tighter limit (43.4 of 48.5 ms busy on base, GPU 34.4 ms).
- **The title's submitting thread spends ~32 ms a frame (boat: 27) inside our own PE code**: the heap sync that runs
  in front of every Execute (queue.rs -> `descriptor::sync_heaps`, synchronous in standalone mode), 28 ms of it
  "making". *Solid* (the PE's own line, every run, main included). That, not a wait for the GPU, is most of what the
  renderer waits for: fences handed 5 ms late change nothing (see "The title's side").
- **A cut of that cost made frames slower** (not committed): the title delivered sooner, and the texture refills
  grew from 3.5-14 to 32-83 MB a present. The refill loop has no bound of its own (see "The refill loop").
- **Refill loop root causes & fix (2026-12-02, `perf/texture-refill-loop`, base `4a9dbe5`):** three
  console-faithful fixes (`vklive` `take_written` on Execute/Present/flush only, `live_cover` ignoring
  the 3 ms `rests()` window on aliases, and deferring unnamed textures in `TexWatch`/`refresh_dirty`
  until named or copied) cut `boat-sarc1` refills by **-83.6%** (`5.28M -> 0.86M`), refilled MB by
  **-55.6%**, `gpu: texture fills` GPU time by **-61.4%**, `tex: refresh dirty` CPU time by **-61.3%**,
  and `blocks guarded again` by **-74.9%** (overall `boat-sarc1` 140s FPS remained within scene/run
  variance `19.40 -> 18.67`; `boat-sarc0` refills `-75.1%` / MB `-72%..90%`). See below.
- fix-2's base costs against main 3feb65cf (one run of main, m1): renderer +4 ms a present (index slots 14.2
  against 11.5, texture refresh 3.5 against 1.3), frame 57.7 against 59.7 ms (mean of four base arms).

## The breakdown (prison, settled, base = fix-2 5a5cfd99, ms a present, frame 57-61 ms)

By resource (evidence: `tools/units.py -v`, `tools/incl.py` on prof0/prof1, `tools/gpuidle.py`, threads.txt):

| what | ms a present | evidence |
|---|---|---|
| GPU busy | 42.2-43.0 (69-76 %) | gpuidle.py on a1-a4, m1; gpubusy.txt last 15 s |
| GPU idle | 15-19: next work being recorded 5.5-6.9, handed over and not yet submitted 5.9-7.2, renderer not begun 3.3-5.2, submitted and not started 0.5 | gpuidle.py |
| renderer (vkback-live), all events | 51.8-54.1, on CPU 48.4-50.3, idle 5.7-8.9 | units.py a1-a4 |
| of it Execute | 39.8-42.0 | |
| .. index slots (the slots an Execute brings) | 13.9-14.4 | "live: slot_reads at Execute" |
| .. run_list | 18.4-19.5: draw/dispatch recording 8.1-8.4, in-list slot reads 4.6-5.0, decode_call 2.1, state calls ~4 | prof1 |
| .. texture refresh (270-370 textures a present filled again) | 1.5-4.6 | "tex: refresh dirty"; radv CmdCopyBufferToImage 2.6 of it |
| of it list recording (events sorted into per-list Vecs) | ~6.5-7 (allocator 5.3 and memmove 2.9 in all of the renderer) | prof1: event_inner without call_inner; callers.py |
| of it Signal (lists a queue held behind waits run there) | 1.9-2.0 | |
| of it Present | 1.6-2.0 | |
| submission thread (vkback-submit) | ~31: vkQueueSubmit 23.9 (10 a present, 2.4 ms each), descriptor wait 2.8, present calls 2.9, replay wait 1.8 | l3 (the timers of 7d92a9ec) |
| descriptor helper (vkback-desc) | 10.8-11.2 | "aside: descriptor bytes" |
| recording threads (3) | ~3 each | threads.txt |
| title: five worker threads | ~23 each (40 % of a core), 17 % of it in ntdll.dll | prof0 threads.py |
| title: PE-side heap sync (victory-records, 3 threads) | 31 in all (96k changed slots found and sent) | log.txt "descriptor records the title copied" |

By chain (two frames each of a2, l2, c1: `tools/frame2.py <run> 20 2`):

| step of a frame | ms | whose |
|---|---|---|
| the title's Present is handled -> its next frame's first batch arrives | 2-16 | title, with our heap sync in front of each Execute (~32 ms a frame in all, most at the frame's first) |
| that batch (3-7 MB of list recording, one Execute at its end) is decoded | 4-6 | ours (list stage); in pieces since c711ee35 |
| 2-3 one-list Executes, each waited for by the title (next batch comes ~1 ms after its result) | 3.4-8 each | ours: mostly index slots |
| each of those: Execute ended -> vkQueueSubmit returned | 3.5 median (0.4 with 64 MiB chunks) | ours: the kernel's walk over the buffer objects |
| the many-list Executes, back to back | 28-34 | ours (renderer) |
| the GPU's burst for them | ~40, overlapping the next frame's start by ~20 | GPU |

## What was changed (six commits, signed; the sixth lowers oversize.txt)

| commit | what | measured |
|---|---|---|
| 1b6d6372 (+ 0e03e854 label) | **List stage** (`live/liststage.rs`): the list recordings are built by a `Decoder`, on thread `vkback-decode`; the renderer gets `Decoded` batches (events to act on, each Execute with its slots and its lists as closed then) | ABBA 1 (l1 a1 a2 l2): renderer all events 47.5, 45.9 against 53.6, 51.8; frame 60.4, 59.9 against 60.4, 57.6 ms: no gain |
| 7d92a9ec | Submission thread's own time in the profile line | measurement only |
| c711ee35 | PE: events go to the unix side every 256 KiB, not every 8 MiB (the list stage works while the title records) | with the two others, ABBA 2 |
| a88b8e5f | HLE: pool chunks 64 MiB by default, not 4 (120 buffer objects, not 1,782) | vkQueueSubmit 0.37 ms each against 2.4; 4.7-5.2 ms a present against 23.9; Execute end -> submitted 0.4 against 3.5 ms; GPU idle "handed over, not submitted" 2.0-2.6 against 5.9-7.2; +72 MB held |

ABBA 2, all of it against base (n1 a3 a4 n2; GTT budget 15.64-15.66 GB on all; no device loss in any run):

| run | build | fps | mean / p50 / p90 ms | renderer all | renderer idle | vkQueueSubmit | GPU busy |
|---|---|---|---|---|---|---|---|
| n1 | new | 17.32 | 57.7 / 56.7 / 79.4 | 44.8 | 12.5 | 4.7 | 42.1 |
| a3 | base | 16.68 | 60.0 / 56.8 / 80.9 | 54.1 | 5.8 | (23.9 in l3) | 42.4 |
| a4 | base | 16.44 | 60.8 / 57.7 / 90.1 | 51.8 | 8.9 | | 42.2 |
| n2 | new | 17.19 | 58.2 / 56.3 / 89.4 | 46.0 | 12.4 | 4.9 | 42.7 |
| m1 | main 3feb65cf | 17.33 | 57.7 / 56.3 / 76.6 | 48.7 | 9.2 | | 42.8 |

ABBA 3, the boat (START=boat, 135 world s, no early end; the last 240 presents = the deck; GTT budget 15.65-15.66 GB):

| run | build | fps | mean / p50 / p90 ms | renderer all | renderer idle | GPU busy | GPU idle: handed over, not submitted |
|---|---|---|---|---|---|---|---|
| bn1 | new | 22.02 | 45.4 / 44.4 / 56.0 | 38.5 | 6.9 | 34.2 (75 %) | 2.2 |
| ba1 | base | 20.43 | 48.9 / 47.4 / 63.1 | 43.5 | 5.3 | 34.5 (70 %) | 7.2 |
| ba2 | base | 20.77 | 48.1 / 46.9 / 60.3 | 43.3 | 4.8 | 34.4 (71 %) | 7.2 |
| bn2 | new | 21.85 | 45.8 / 45.0 / 57.7 | 37.3 | 8.9 | 34.4 (75 %) | 1.9 |

Over the whole boat run (world 10..125 s, cutscene skips included) the arms do not separate: 21.4 and 22.0 fps against
22.1 and 21.2. Compare the deck window, not `fps.txt`, and not a longer window (`units.py -n 16` mixes scenes that
shift between runs). Picture gate: see the hand-off.

## Why every submission cost 2.4 ms (*solid*)

- RADV keeps one global buffer-object list for a device with descriptor buffers or buffer device addresses, and
  passes all of it with every submission; the kernel walks it (reserve, validate, add the fence) in each
  `vkQueueSubmit`. vkback's device held the pool's 1,782 chunks (the title's three allocations of 6,236 + 712 + 188
  MB in 4 MiB buffer objects) plus a few hundred of its own.
- Measured per submission over one run (l3): 1.2-1.5 ms at the menu (1,782 chunks, 9 images of their own, nothing
  to draw), 2.4-4.1 ms in the world; with 64 MiB chunks (120): 0.37 ms in the world. vkback-live-cpu.md's "1.1-1.5
  ms, almost all in the kernel" was this, unexplained then.
- Still in the list: every depth twin's image memory and its staging buffer (twin.rs: `own_memory` and `d.buffer`,
  both kept in `DepthTwin`; 316 twins in the cell = ~630 allocations), each image over 64 MiB, the arena's blocks
  (33). *Guess:* a twin arena would take most of the remaining 0.37 ms; `UMEM_MEMREPORT=1` lists allocations by
  owner and would say.
- Rule for new code: **a `vkAllocateMemory` per object is paid at every submission, not once.** Suballocate.

## Why the list stage alone gave nothing

- It took 6.8 ms a present off the renderer (the "aside: list stage" label) and the renderer idled 7 ms more.
- `tools/idle.py`: of the 12-13 ms idle, 3.9-4.7 ms were the renderer waiting for the stage on a batch that arrived
  while it was idle: a frame's first submissions come as one batch of 3-7 MB with the Execute at its end. Decoding it
  was in series with the title's wait before, and stayed so. c711ee35 sends the events in 256 KiB pieces.
- The rest of the idle time is the wait for the title's next batch (7-10 ms a present in every build).

## The title's side (what the renderer waits for)

- **Experiment: everything the GPU reached is handed to the title late** (a sleep in the fence watcher, env
  `VKB_X_HANDED_DELAY_US`, never committed; x0, xd5, xd10, one run each, all three while a system backup (restic,
  1.1-1.4 cores) ran, so only comparable with each other): 0 ms 65.8 ms a frame (p50 62.7), 5 ms 64.6 (62.7), 10 ms
  71.8 (70.6). The trace confirms the delay (reached -> handed 5.06 ms median in xd5). *Inconclusive as numbers,
  clear as a direction:* the title has at least 5 ms of slack on what it gets back from the GPU; its fence waits are
  near the critical path, not on it.
- **The heap sync.** In standalone mode the title's ExecuteCommandLists calls `descriptor::sync_heaps()` itself
  (queue.rs:584; the D3D12 path's `sync_aside` thread is not used): per frame ~185 changed heap pages, 370-410k slots
  compared, ~100k found changed and sent. The PE's line gives 31-33 ms a frame in the cell and 27 on the boat, of
  which 27-29 (23-24) "making". Making is `sink.take` -> `SentSlots::send` -> `record::slot`: per slot one lock of
  the global `LOOSE` mutex and one BTreeMap insert, from four threads at once (the submitting thread and the three
  `victory-records` threads; these are the threads at 17 % with 8 % in ntdll in the profile).
- *Superseded 2026-11-29 (prison30): landed on greenfield/prison30 (4ec37eed0); on the 3 GiB title VRAM cap it is a
  clear gain (prison frame 49-50.5 -> 42.7-42.9 ms, interleaved), see prison30.md.* **Tried, measured, not committed** (`<scratch>/cpu-perf-1/heapsync-loose.patch`): each job gathers its slots in a
  buffer of its own and appends it under one lock; the list is sorted by handle with the latest read of a slot
  winning (each read numbered) where the Execute takes it. Heap sync 14.0-14.2 ms a frame (making 7.8-8.6), the
  renderer's wait for the title's batches 7.3-7.6 ms a present against 9.5-10.5. **Frames got slower**, ABBA 4 (h1 n3
  n4 h2, all under the backup): 62.4 and 64.0 ms against 57.8 and 60.3; renderer all events 52.1, 54.3 against 45.4,
  46.8; GPU busy 47.8, 46.6 against 42.7, 43.0 ms a present.

## The refill loop (why a faster title made frames slower)

- In h1 and h2 the textures filled again were 613-841 a present with **83 and 32 MB a present**; in the 15 other
  settled runs of the day 196-609 with 3.5-13.9 MB. Write reports 886-1,159 a present against 682, textures marked
  624-888 against 301-385, `refresh_dirty` 10-11 times a present against 4-6, texture fills 4.3-5.8 ms of GPU time
  a present against 1.0-1.3. Slot and list-call counts were the same, so the picture's work did not change.
- *Guess, not proven:* some texture memory is written all the time (by the title, or it shares a 64 KiB block with
  memory that is), and each round of "write fault -> report with the PE's next batch -> refill at the next Execute ->
  guard again with the PE's next batch" fills the whole texture again. How many rounds fit in a frame depends on how
  fast the PE's batches and the renderer answer each other, so anything that makes the title's thread or the
  renderer faster buys more refills. A refused refill is already tried at most once a present (texwatch.rs,
  backoff); a refill that works has no such limit.
- Before the heap-sync cut (or any other title-side cut) can pay: find which textures these are and whether their
  bytes change (hash the source at a refill, count unchanged ones), then decide the bound with the maintainer: once
  a present per texture is a deviation from "the GPU reads memory at the draw" and needs a picture check.

### Measured root causes & console-faithful fix (2026-12-02, base `4a9dbe5`, RX 9070 XT, Mesa 26.3.1)

- **Diagnostic breakdown (temporary counters on `boat-sarc1`, 100 s world):**
  1. **100% of `live_cover` `uncovered` feedback came from `g.rests()` (`protect_alias`):** `13.5k-18.2k`
     blocks/s returned `uncovered` from `live_take_written` and were immediately re-injected into
     `live_written()`, creating a self-feeding fake write loop across batches even without new writes
     (`fly=0, left=0, fail=0, bad_old=0, rest=13,480..18,173/s`). `live_protect` already re-arms the
     primary block immediately on `live_take_written`, so honouring the 3 ms `rests()` window on aliases
     caused `live_cover` to loop on its own `uncovered` entries.
  2. **Over half of `live_take_written` calls came from `Signal` and `CopyPageMappingsRanges`:** e.g.
     `exec=418, sig=418, map=36, pres=19, flush=19` per sec — non-sampling queue calls flushed and
     re-armed guards ~2x per Execute.
  3. **~73% of all refills were `unnamed` textures (`!self.naming.contains_key(&id)`):** ~75k-87k of
     ~108k-116k refills per 60-frame window belonged to textures no descriptor slot currently pointed to.
- **Console-faithful fix (`perf/texture-refill-loop`):**
  - `crates/victory-gpu/src/vklive.rs`: split `flush_now` from `take_written` so only `Execute`,
    `Present`, and explicit `flush()` run `live_take_written`; `Signal`, `Wait`, and
    `CopyPageMappingsRanges` still flush the batch immediately.
  - `crates/victory-gpu/src/watch.rs` & `watch/live.rs`: pass `honor_rest=false` to `protect_alias`
    from `live_cover` (keeping `true` for the D3D12 `cover` path), ending the `rests()` self-loop.
  - `greenfield/vkback/src/{texwatch.rs,refresh.rs,slotwrite.rs,lib.rs}`: move dirty `unnamed`
    textures (already filled once) into `TexWatch::deferred`; `TexWatch::written`/`tick` keep them
    out of `dirty` until a slot names them (`slot_set`) or a GPU copy/resolve reads them (`used_now`,
    `copy_texture_region` Subresource dst) via `ensure_fresh`.
- **Measured (interleaved A/B/B/A on `boat-sarc1`, 0..140 s world window, `4a9dbe5`):**
  - `presents` / `refreshed`: A1 `4299` / `5,145,017 (54,109 MB)`, A2 `4780` / `5,413,000 (72,435 MB)`
    (mean `5,279,009`, `63,272 MB`) -> B1 `4113` / `841,128 (28,305 MB)`, B2 `4601` / `887,409 (27,820 MB)`
    (mean `864,269`, `28,063 MB`; **-83.6% refills, -55.6% MB**).
  - `gpu: texture fills` (total / last 5 windows avg): A `10,324 / 11,370 ms` (`5.29M / 5.58M` ops) ->
    B `3,974 / 4,397 ms` (`994k / 1.06M` ops; **-61.4% GPU fill time, -81.1% fill ops**).
  - `tex: refresh dirty` (total): A `14,904 / 18,002 ms` -> B `6,412 / 6,331 ms` (**-61.3%**, `-10.1 s`).
  - `live: ev title memory written` (total): A `2,979 / 3,075 ms` -> B `1,922 / 2,185 ms` (**-32.1%**).
  - `blocks guarded again` (last 5 s avg): A `24,991 / 18,460/s` -> B `6,180 / 4,747/s` (**-74.9%**).
  - Frame rate / busy (`boat-sarc1`): A `18.16 / 20.64 fps` (`55.1 / 48.5 ms`, renderer `41.2 / 36.8`,
    GPU `33.2 / 31.5`) vs B `17.35 / 19.98 fps` (`57.6 / 50.0 ms`, renderer `41.2 / 36.0`, GPU `32.4 / 30.4`):
    overall fps stays within `boat-sarc1` scene/run variance while `render:slots/descriptors` dominates
    (`19.0-34.0 s` above 33.3 ms line).
  - `boat-sarc0` (2 screenshot-check pairs, 110 s launches): `refreshed` dropped `1,232,059 (68,547 MB)`
    / `1,268,775 (15,051 MB)` -> `305,865 (6,739 MB)` / `317,370 (4,886 MB)` (**-75% refills**); last
    window `tex: refresh dirty` `146 / 157 ms` -> `69 / 47 ms`; fps `14.5 / 20.6` -> `19.6 / 20.1`.
  - **Verification:** Screenshot check (`boat-sarc0`, `2560x1440`, +12 s world, visually inspected): clean
    rendering, no missing/stale textures (`PSNR=19.40 dB` due to idle character head/stance shift;
    `0` `UNKNOWN` loud errors). VVL (`boat-sarc0`, ~125 s world, `1520` shown): `0` new VUIDs (only the 4
    listed in `docs/TASKS.md`).

## Checked and ruled out, or small (maintainer's audit list, 2026-11-28)

- Shader meta file read at every pipeline lookup: 0 ms in the settled frame (no label above 0.2 ms a present); it
  is a load and streaming cost (721 ms over fix-2 p3's whole run).
- A Vec per Viewports/Barrier/VertexBuffers call in `decode_call`: inside its 2.1 ms a present (allocator share of
  it ~0.2 ms in callers.py).
- The event stream copied twice (vkback-unix `to_vec`): on the title's sending thread (libc 12 % of its 31 %),
  ~0.3 ms a present; not on the renderer.
- Fence hand-over (reached -> handed): 0.01 ms mean in idle.py's chains; handed -> the title's next batch 0.8 ms.
- `release()` in Signal (1.6 ms): it runs lists a queue held behind waits; real list work, not overhead.
- umem state lock: the renderer's lock waits are 0.1-7 ms per 5 s in the settled cell.

## Method and tools (<scratch>/cpu-perf-1/tools)

- `run.sh <name> <bindir> [env..]` (verify/run2.sh with MEASURE=1; `PERFALL="35 15"` = perf of every thread, fp
  stacks; `PERFDW` = dwarf stacks of the renderer; `STACKS` = eu-stack samples; `GATE=1`), `ab.sh name:bindir ...`.
- `units.py [-v] [-n N]`: the renderer's units and fps/p50/p90 over the last N profile lines, idle from the lat trace.
- `idle.py`: the renderer's idle time split into "waiting for the title's batch" and "waiting for the list stage".
- `gpuidle.py`: GPU busy and idle a present from the lat timestamp pairs on the CPU clock, the idle time split by
  where the next work was (being recorded, handed over, submitted, not begun). **Pitfall found on the way:** the
  submission thread merges batches and logs one `submit` line with the last serial; a tool that keeps only serials
  with a `submit` line drops half the GPU's intervals (it read 35 % busy and "22 ms submitted, not started").
- `frame2.py <run> <k> <n>`: title batches, renderer stretches and GPU stretches of n frames as one timeline.
- `threads.py`, `incl.py`, `callers.py`: per-thread CPU, inclusive/self per function, callers of the allocator from
  `perf script` text. Frame-pointer stacks lose the caller of libc leaf functions; use `PERFDW` for those.
- A perf.data cut off when the run ended ("data size field is 0") is readable after writing the data size into the
  header and zeroing the feature bits (done by hand for prof1; in run.sh `wait` now keeps perf alive).
- The GPU clock drifts 4.8 ppm against CLOCK_MONOTONIC: take the offset inside the window that is measured.

## Next (ranked by expected gain)

1. **GPU time per present: 42.5 ms**, more than the 33 ms budget on its own: no CPU change reaches 30 fps while
   this stands. It is not new: `gpuidle.py` reads 42.2 ms (67 %; sysfs in that run 66 %) on gpu-2's own baseline trace
   (gpu2/g1, 2026-11-27 14:06), 44.7-46.0 on perf-9's and perf-10's, 42.0-42.2 on rec-par's. **Correction to gpu-time.md:** its "33.5 ms
   GPU per present, busy 52 %" (and 31.9 after the dynamic-state cache) came from gpu2/settled.py, which keeps only
   serials that have a `submit` line; the submission thread merges batches under one line, so about half the
   intervals were left out. Differences between its arms may still hold; the absolute numbers do not. This also
   explains rec-par's "18 ms on the taped arms, 31-34 on the others" (perf-spikes.md hand-off 11).
2. **The refill loop, then the heap sync.** Bound the refills of textures that are written all the time (above),
   then land `heapsync-loose.patch`: it takes ~18 ms a frame off the title's submitting thread. After that the
   remaining 14 ms of the sync (asking 2-3, comparing, the rest of making) can move to the D3D12 path's aside thread
   (`begin_sync_heaps`), which standalone does not use.
3. **Index slots at the frame's first Executes** (5-8 ms each, in series with the title's wait): let the PE's heap
   sync send its early rounds as they are found and let the renderer write them when they arrive, not at the
   Execute. The console writes a descriptor when the title writes it, so earlier is the faithful order.
4. Even without the loop, 196-609 textures a present are filled again in a settled scene (a write report is a
   64 KiB block and every texture touching it is marked, texwatch.rs `PAGE`): 1.5-4.6 ms of the renderer and 1.0-1.3
   ms of GPU time a present.
5. The twin arena (above), to finish the submission cost.
6. fix-2 against main: index slots +2.7 ms a present (slots retried after a refusal, rewritten slots): look at what
   fix-1's retries cost per present.
