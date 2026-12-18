//! # nitro-sequencer
//!
//! Pure Rust, zero-dependency software synthesizer and byte-exact emulator of the
//! **Nintendo DS NitroSDK SND sound driver**: the ARM7 sequencer that plays NITRO-Composer
//! sequences (`SSEQ`, `SSAR`) through instrument banks (`SBNK`) and wave archives (`SWAR`) in
//! thousands of DS games.
//!
//! The driver is a port of the retail ARM7 code (players, tracks, software channels,
//! envelopes, sweeps, LFOs, channel allocation and the register writes), checked tick by tick
//! against the retail drivers run in an emulator. It drives the hardware model of the
//! companion crate [`nds_spu`], which turns the registers into PCM.
//!
//! ## What is exact and what is modelled
//!
//! - **Exact (golden-gated):** the sound registers after every driver tick (`0x04000400 ..
//!   0x04000520`: per-channel control, source, timer, loop and length, plus `SOUNDCNT`) for
//!   the canonical drive described in [`Renderer`]. The gate compares them with the retail
//!   ARM7 driver of real games, one driver build per SDK generation ([`Variant`]).
//! - **Shared assumption:** the driver reads back one hardware bit, the busy flag of
//!   one-shot channels; both sides use the same timer-clock count for it
//!   ([`nds_spu::Hardware::advance`]). The BIOS pitch and volume tables are the ARM9 SND
//!   library's copies (see [`tables`]).
//! - **Modelled:** the PCM mixing in [`nds_spu`] (interpolation, narrowing shifts, PSG and
//!   noise waveforms) follows the NITRO Programming Manual's block diagrams but is not
//!   verified against hardware.
//!
//! ## Quickstart
//!
//! ```no_run
//! use nitro_sequencer::{Renderer, SequenceData, Variant};
//!
//! # let (sseq, sbnk, swar) = (vec![0u8; 0], vec![0u8; 0], vec![0u8; 0]);
//! let data = SequenceData::sseq(&sseq, &sbnk, [Some(&swar[..]), None, None, None]);
//! let mut r = Renderer::new(&data, Variant::NITRO_4).unwrap();
//! let mut pcm = Vec::new(); // interleaved stereo i16 at nds_spu::OUTPUT_RATE_HZ
//! for _ in 0..1000 {
//!     r.tick();                      // one driver tick (~5.2 ms)
//!     let regs = r.registers();      // per-tick channel state
//!     # let _ = regs;
//!     r.render_interval(&mut pcm);   // the audio until the next tick
//!     if r.is_finished() {
//!         break;
//!     }
//! }
//! ```

#![cfg_attr(not(feature = "std"), no_std)]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

extern crate alloc;

use alloc::vec::Vec;
use core::fmt;

pub mod engine;
pub mod tables;
pub mod variant;

pub use engine::Driver;
pub use nds_spu;
pub use variant::Variant;

use nds_spu::{Hardware, Memory};

/// Timer clocks per driver tick: the SND alarm period, 2728 OS ticks of 64 bus clocks
/// (174592 bus clocks, about 5.21 ms), read from the retail drivers.
pub const TICK_TIMER_CLOCKS: u32 = 87_296;
/// Most stereo frames one tick interval renders (170.5 on average, see
/// [`Renderer::render_interval`]).
const FRAMES_PER_TICK_MAX: usize = (TICK_TIMER_CLOCKS / nds_spu::OUTPUT_PERIOD) as usize + 1;
/// Address the canonical layout places the first file at (a region apart from the driver
/// image, so files of any size fit; only `SOUNDxSAD` values depend on it).
pub const DATA_BASE: u32 = 0x0800_0000;
/// Alignment of every file in the canonical layout.
pub const DATA_ALIGN: u32 = 0x100;
/// Address of the shared work block in the canonical layout.
pub const SHARED_WORK_ADDR: u32 = 0x02D1_0000;

/// Errors.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// The sequence file is not an `SSEQ` / `SSAR`.
    NotSequence,
    /// The bank file is not an `SBNK`.
    NotBank,
    /// A wave archive is not an `SWAR`.
    NotWaveArchive(usize),
    /// A file is too short for its header.
    Truncated,
    /// The SSAR record does not exist.
    NoSuchRecord(u32),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NotSequence => f.write_str("not an SSEQ or SSAR file"),
            Error::NotBank => f.write_str("not an SBNK file"),
            Error::NotWaveArchive(s) => write!(f, "wave archive slot {s} is not an SWAR file"),
            Error::Truncated => f.write_str("file truncated"),
            Error::NoSuchRecord(i) => write!(f, "SSAR has no sequence {i}"),
        }
    }
}

#[cfg(feature = "std")]
impl std::error::Error for Error {}

fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    b.get(o..o + 4)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

/// The files one sequence plays from, as stored in an SDAT.
#[derive(Debug, Clone, Copy)]
pub struct SequenceData<'a> {
    /// The `SSEQ` or `SSAR` file.
    pub seq: &'a [u8],
    /// Offset of the sequence inside the file's data (0 for an `SSEQ`; the record offset for
    /// an `SSAR` sequence).
    pub offset: u32,
    /// The `SBNK` file.
    pub bank: &'a [u8],
    /// The bank's four wave-archive slots (`SWAR` files).
    pub wave_archives: [Option<&'a [u8]>; 4],
}

impl<'a> SequenceData<'a> {
    /// An `SSEQ` with its bank and wave archives.
    pub fn sseq(seq: &'a [u8], bank: &'a [u8], wave_archives: [Option<&'a [u8]>; 4]) -> Self {
        Self {
            seq,
            offset: 0,
            bank,
            wave_archives,
        }
    }

    /// Sequence `index` of an `SSAR` (its record's offset), with its bank and wave archives.
    pub fn ssar(
        ssar: &'a [u8],
        index: u32,
        bank: &'a [u8],
        wave_archives: [Option<&'a [u8]>; 4],
    ) -> Result<Self, Error> {
        if ssar.get(..4) != Some(b"SSAR") {
            return Err(Error::NotSequence);
        }
        let n = u32_at(ssar, 0x1C).ok_or(Error::Truncated)?;
        if index >= n {
            return Err(Error::NoSuchRecord(index));
        }
        let offset = u32_at(ssar, 0x20 + 12 * index as usize).ok_or(Error::Truncated)?;
        Ok(Self {
            seq: ssar,
            offset,
            bank,
            wave_archives,
        })
    }
}

/// Where the files sit in the driver's address space. Register values that hold addresses
/// (`SOUNDxSAD`) depend on it; [`Layout::canonical`] is the layout the golden harness uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    /// Sequence file address.
    pub seq: u32,
    /// Bank file address.
    pub bank: u32,
    /// Wave archive addresses (0 = empty slot).
    pub wave_archives: [u32; 4],
}

impl Layout {
    /// Files placed one after another from [`DATA_BASE`], each aligned to [`DATA_ALIGN`]:
    /// the sequence file, the bank, then the wave archives in slot order.
    pub fn canonical(data: &SequenceData<'_>) -> Self {
        let mut top = DATA_BASE;
        let mut place = |len: usize| {
            let a = top.wrapping_add(DATA_ALIGN - 1) & !(DATA_ALIGN - 1);
            top = a.wrapping_add(len as u32);
            a
        };
        let seq = place(data.seq.len());
        let bank = place(data.bank.len());
        let mut wave_archives = [0u32; 4];
        for (i, w) in data.wave_archives.iter().enumerate() {
            if let Some(w) = w {
                wave_archives[i] = place(w.len());
            }
        }
        Self {
            seq,
            bank,
            wave_archives,
        }
    }
}

/// The sound unit's view of the data: its source address is 27 bits wide, so the canonical
/// data window at [`DATA_BASE`] appears to it at `DATA_BASE & 0x07FF_FFFF`.
struct DataView<'a>(&'a Memory);

impl nds_spu::Bus for DataView<'_> {
    fn read8(&self, addr: u32) -> u8 {
        let a = if addr < 0x0200_0000 {
            addr | DATA_BASE
        } else {
            addr
        };
        self.0.read8(a)
    }
}

/// Plays one sequence through the driver and the hardware model.
///
/// The canonical drive (what the golden harness runs on the retail driver): the driver's
/// init calls, `SOUNDCNT` enable and master volume 127, then one driver tick per
/// [`Renderer::tick`]. On the first tick the start-sequence command runs on player 0 in the
/// command slot (after the register update); every tick is a periodic tick. The player keeps
/// the driver's defaults (volume 127, priority 64, all channels allocatable) and the shared
/// work block exists (sequence variables work).
#[derive(Debug, Clone)]
pub struct Renderer {
    driver: Driver,
    hw: Hardware,
    mem: Memory,
    layout: Layout,
    base: u32,
    offset: u32,
    ticks: u64,
    advanced: bool,
}

impl Renderer {
    /// Load the files at their canonical addresses.
    pub fn new(data: &SequenceData<'_>, variant: Variant) -> Result<Self, Error> {
        Self::with_layout(data, variant, Layout::canonical(data))
    }

    /// Load the files at the given addresses.
    ///
    /// Addresses wrap in the 32-bit address space and a later file shadows an earlier one
    /// where they overlap (order: sequence, bank, wave archives). For the rendered audio the
    /// wave data must be reachable through the sound unit's 27-bit source address: main-memory
    /// addresses (`0x0200_0000..0x0800_0000`) or the canonical window at [`DATA_BASE`].
    pub fn with_layout(
        data: &SequenceData<'_>,
        variant: Variant,
        layout: Layout,
    ) -> Result<Self, Error> {
        let magic = data.seq.get(..4).ok_or(Error::Truncated)?;
        if magic != b"SSEQ" && magic != b"SSAR" {
            return Err(Error::NotSequence);
        }
        if data.bank.get(..4) != Some(b"SBNK") {
            return Err(Error::NotBank);
        }
        let data_off = u32_at(data.seq, 0x18).ok_or(Error::Truncated)?;
        u32_at(data.bank, 0x38).ok_or(Error::Truncated)?;
        let mut mem = Memory::new();
        mem.map(layout.seq, data.seq);
        mem.map(layout.bank, data.bank);
        for (i, w) in data.wave_archives.iter().enumerate() {
            if let Some(w) = w {
                if w.get(..4) != Some(b"SWAR") {
                    return Err(Error::NotWaveArchive(i));
                }
                mem.map(layout.wave_archives[i], w);
                mem.write32(
                    layout.bank.wrapping_add(0x18 + 8 * i as u32),
                    layout.wave_archives[i],
                );
            }
        }
        let mut hw = Hardware::new();
        // SND_Enable, SND_SetOutputSelector(0, 0, 0, 0), SND_SetMasterVolume(0x7f)
        let c = hw.read8(0x0400_0501) | 0x80;
        hw.write8(0x0400_0501, c);
        let c = hw.read8(0x0400_0501) & 0x80;
        hw.write8(0x0400_0501, c);
        hw.write8(0x0400_0500, 0x7F);
        Ok(Self {
            driver: Driver::new(variant),
            hw,
            mem,
            layout,
            base: layout.seq.wrapping_add(data_off),
            offset: data.offset,
            ticks: 0,
            advanced: false,
        })
    }

    /// Run one driver tick. Time advances by [`TICK_TIMER_CLOCKS`] first (unless
    /// [`Renderer::render_interval`] already rendered that interval).
    pub fn tick(&mut self) {
        if self.ticks > 0 && !self.advanced {
            self.hw.advance(TICK_TIMER_CLOCKS);
        }
        self.advanced = false;
        let d = &mut self.driver;
        d.update_channels(&mut self.hw);
        if self.ticks == 0 {
            d.start_seq(&self.mem, 0, self.base, self.offset, self.layout.bank);
        }
        d.seq_main(&self.mem, true);
        d.channel_main(true, &self.hw);
        d.update_shared_work(&self.hw);
        d.calc_random();
        self.ticks += 1;
    }

    /// Render the interval up to the next tick as interleaved stereo `i16` samples at
    /// [`nds_spu::OUTPUT_RATE_HZ`] (170 or 171 frames per tick).
    pub fn render_interval(&mut self, out: &mut Vec<i16>) {
        let mem = DataView(&self.mem);
        out.reserve(2 * FRAMES_PER_TICK_MAX);
        self.hw.render(&mem, TICK_TIMER_CLOCKS, &mut |l, r| {
            out.push(l);
            out.push(r);
        });
        self.advanced = true;
    }

    /// The sound registers `0x04000400..0x04000520` after the last tick.
    pub fn registers(&self) -> &[u8; nds_spu::regs::LEN] {
        self.hw.registers()
    }

    /// The player stopped and no channel is busy.
    pub fn is_finished(&self) -> bool {
        self.ticks > 1 && !self.driver.player_active(0) && self.hw.busy_mask() == 0
    }

    /// Ticks run so far.
    pub fn ticks(&self) -> u64 {
        self.ticks
    }

    /// The driver state.
    pub fn driver(&self) -> &Driver {
        &self.driver
    }

    /// The hardware model.
    pub fn hardware(&self) -> &Hardware {
        &self.hw
    }

    /// The hardware model, mutable (e.g. to log the register writes for a replay).
    pub fn hardware_mut(&mut self) -> &mut Hardware {
        &mut self.hw
    }

    /// The sample memory as the driver sees it.
    pub fn memory(&self) -> &Memory {
        &self.mem
    }

    /// The layout in use.
    pub fn layout(&self) -> Layout {
        self.layout
    }
}
