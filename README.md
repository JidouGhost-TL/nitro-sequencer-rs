# nitro-sequencer

**Pure Rust model of the Nintendo DS NitroSDK SND sound driver: NITRO-Composer sequences (`SSEQ`, `SSAR`) through banks (`SBNK`) and wave archives (`SWAR`). The sound registers it writes are byte-exact, tick by tick, against the retail drivers; the audio comes from the `nds-spu` hardware model.**

[![License](https://img.shields.io/badge/license-MIT%2FApache--2.0-blue.svg)](#license)
[![no_std](https://img.shields.io/badge/no__std-compatible-success.svg)](#features)

> **Looking for a ready-to-use CLI?** `ndskit audio render game.nds -o bgm.wav` (or an `.sdat` with `--seq NAME`) plays any sequence of a DS cartridge through this crate, as part of the **ndskit** toolkit.

Most DS games play their music and sound effects with the sound driver of Nintendo's NitroSDK: a sequencer on the sub-processor (ARM7) that reads NITRO-Composer sequences, allocates the sixteen hardware channels, runs envelopes, sweeps and LFOs and writes the sound registers every 5.2 ms. `nitro-sequencer` is that driver, ported from the retail ARM7 code and checked tick by tick against it. The hardware it drives is the companion crate **nds-spu**.

---

## Features

- **One dependency**, its hardware crate `nds-spu` (which has none).
- **`#![no_std]` + `alloc`** (`default = ["std"]`; `std` only adds `std::error::Error`), **`#![forbid(unsafe_code)]`**, Rust 1.75 or later.
- **Corrupt input**: addresses read from the files wrap in the 32-bit address space and unmapped memory reads zero; a track that loops without waiting is stopped (`Driver::runaway`). `tests/hostile_input.rs` runs corrupted and random files in a debug build without a panic.
- **The whole driver**: players, the 32-track pool, the command set (notes, waits, programs, jumps, calls, loops, variables and comparisons, random and variable arguments, conditional `if` prefix, tie, portamento, sweep, LFO, ADSR overrides, mute), channel allocation by priority and loudness in the driver's channel order, envelope / sweep / LFO / volume / pitch / pan per tick, register writes.
- **Driver builds**: the driver changed across NitroSDK 2.x, 3.x-5.x and TwlSDK. [`Variant`] switches each behaviour that differs; `Variant::detect(arm7_module)` reads a game's own build from its ARM7 module, whether the driver there is compiled to ARM or to Thumb (some ARM7 components carry a Thumb build of the same driver; it behaves identically).
- **Per-tick channel state**: `Renderer::registers()` returns the 0x120 bytes of sound registers after each driver tick, the output the golden gate compares.
- **Audio**: `Renderer::render_interval` mixes the time between ticks into interleaved stereo `i16` at the hardware rate (32,728.5 Hz) through `nds-spu`.

---

## Quickstart

```toml
[dependencies]
nitro-sequencer = "0.1"
```

```rust,no_run
use nitro_sequencer::{Renderer, SequenceData, Variant};

let (sseq, sbnk, swar) = (std::fs::read("bgm.sseq")?, std::fs::read("bank.sbnk")?, std::fs::read("wave.swar")?);
let data = SequenceData::sseq(&sseq, &sbnk, [Some(&swar[..]), None, None, None]);
let arm7 = std::fs::read("arm7.bin")?;               // the game's ARM7 module, if you have it
let variant = Variant::detect(&arm7).unwrap_or(Variant::NITRO_4);

let mut r = Renderer::new(&data, variant)?;
let mut pcm = Vec::new();
while r.ticks() < 6000 && !r.is_finished() {
    r.tick();                       // one driver tick
    let _state = r.registers();     // 0x04000400..0x04000520 after the tick
    r.render_interval(&mut pcm);    // ~170.5 stereo frames until the next tick
}
# Ok::<(), Box<dyn std::error::Error>>(())
```

---

## Golden test methodology

The ground truth is the retail driver itself. Our harness maps a game's own ARM7 module (static module plus autoloads, at their run addresses) into Unicorn, finds the sound thread, its init calls and the command processor's start-sequence handler structurally, and runs the driver one tick at a time with a canonical drive:

1. the thread's init calls, `SOUNDCNT` enable and master volume 127, the shared work block registered;
2. tick 0: register update, then the start-sequence command (player 0) in the command slot, then sequencer, channel stage, shared work, random step;
3. every further tick: the periodic loop body, after time advanced by one SND alarm period (2,728 OS ticks = 87,296 sound-timer clocks).

`Renderer` runs exactly this drive. After each tick both sides dump the sound registers; the gate compares the SHA-256 of the whole stream (and the tick count; the stop rule is "player stopped and no channel busy"). Two things are shared rather than measured: the busy flag of one-shot channels (counted in timer clocks, `nds-spu`), and the BIOS pitch and volume tables (the ARM7 driver reads them through SVC 0x1B / 0x1C; we use the ARM9 SND library's copies from retail games, identical in hundreds of images).

Results. The first two rows are corpus-wide runs of the research harness over retail cartridges (2026-11-26 and 2026-11-28); they are not reproducible from this repository. The last two rows are the tests in this repository.

| Gate | Result |
| --- | --- |
| Corpus run: every SEQ/SSAR sequence of every DS title with an SDAT, against that title's own driver, 1,536 ticks each | 2,901 titles fully byte-exact (888,733 sequences); 3 titles have a sequence whose loop never waits (the retail driver never returns either); 126 titles have no NitroSDK driver; 79 have no playable sequence |
| Thumb builds (2026-11-28): the 126 titles first filed as having no NitroSDK driver carry the same driver compiled to Thumb (7 build families, NitroSDK 2.0 to TwlSDK 5.5); every sequence against that title's own Thumb driver, 1,536 ticks each | 122 titles fully byte-exact; 4 titles error in the retail driver itself (a 96 MB voice wave archive the game loads its own way) |
| Golden key `snd-synth-render` (`tests/corpus.rs`, external corpus): 149 sequences from up to 2 titles per driver version cluster (31 clusters, NitroSDK 2.0 to TwlSDK 5.5), 32 from the 7 Thumb-build families, 20 from titles that keep their sound files outside an SDAT; 3,000 ticks each | 201 / 201 byte-exact (2026-12-18) |
| Synthetic sequence (`tests/retail_synthetic.rs`, in this repository): our own sequence, bank and wave archive that walk the command set (all variable commands and comparisons, the three LFO targets, sweep, portamento, tie, mute, call, loop, the `if` / random / variable prefixes, PCM8 / PCM16 / ADPCM / PSG / noise, drum set, key split), run on 37 retail driver builds (one per version cluster and Thumb family) | 37 / 37 byte-exact (2026-12-18) |

The retail samples and their goldens live only in the external corpus (`FORMATKIT_CORPUS_DIR`), never in this repository; `tests/corpus.rs` skips without it (`FORMATKIT_CORPUS_REQUIRED=1` turns a missing corpus into a failure). Run it through `tools/run-corpus-safe.sh --release --test corpus`. The synthetic sequence carries no retail data, only the hashes the retail drivers produced for it, so `cargo test` alone compares this crate with the retail drivers. Mutation checks showed that in the 201 retail samples a volume LFO and a variable multiply never change a register; the synthetic sequence is what covers those.

---

## What is exact and what is modelled

- **Exact**: the per-tick register state of the driver for the supported builds, as above.
- **Modelled** (in `nds-spu`): the PCM mix. Its structure follows the NITRO Programming Manual's block diagram; interpolation, rounding, the pan law, PSG and noise waveforms are not documented and are not verified on hardware. A cross-check against DeSmuME (an emulator, a behaviour reference, not hardware) replayed the crate's register writes in a minimal DS image: per-tick level envelopes agree (correlation >= 0.997 on four sequences), PCM waveforms correlate 0.84-0.95 (0.45 on a PSG/noise sequence), and DeSmuME's output is 24 dB louder (a scale difference in the final stage: our model keeps the manual's 28-bit mixer sum and narrows it to 16 bits after the master volume, leaving headroom for 16 full channels; which scaling the hardware uses is not documented).
- **Not modelled**: anything the ARM9 side of a game does to a running sequence (`NNS_Snd*` fades, player volumes, track muting from the game, sequence variables written by the game). The render is the sequence as the driver plays it alone.
- **One sequence at a time**: `Renderer` plays one sequence on player 0 with the canonical drive above. `Driver` holds all 16 players, but only that drive is checked against the retail drivers; several sequences at once and the state a game can change while a sequence plays (pause, tempo ratio, channel locks, master pan) have no golden.
- **Titles with their own sound engine** (no NitroSDK SND driver in the ARM7 module) are out of scope; `Variant::detect` returns `None` for them.
- **Out-of-range bytes**: a volume or attack byte above 127 reads the driver's read-only data after its tables, which differs per build. `Variant::detect` copies those bytes from the game's ARM7 module; the constants `Variant::NITRO_2` / `Variant::NITRO_4` carry zeros there.

---

## Sources

Our own decompiles and disassembly of the retail ARM7 drivers (structure, every command, every formula); the official NITRO Programming Manual and SDK header layouts for registers and file structures. No SDK source code, no community documentation.

---

## Tables

`tables::VOLUME_TABLE` (724 bytes), `ATTACK_TABLE` (19), `CHANNEL_ORDER` (16) and `SHIFT_TABLE` (4) are numeric data read from retail binaries (the SND library and the ARM7 driver). The pitch, decibel and sine tables are equal to the retail ones and follow the formulas in their documentation (`tests/unit.rs` checks them).

---

## License

Licensed under either of:
- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))
