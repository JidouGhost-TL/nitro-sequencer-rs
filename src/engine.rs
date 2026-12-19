//! The sound driver: players, tracks and software channels, ported from the retail ARM7 code.
//!
//! The structure follows the driver's own: a sequence player (16) owns up to 16 tracks taken
//! from a pool of 32; a track interprets its command stream and allocates software channels
//! (16, one per hardware channel) for its notes; every driver tick the channel stage computes
//! envelope, sweep, LFO, volume, timer and pan, and the update stage writes the hardware
//! registers. Field names follow the meaning we read from the decompiles; offsets in comments
//! are the retail structure offsets.

use nds_spu::{Bus, Hardware, Memory};

use crate::tables::*;
use crate::variant::Variant;

/// Number of sequence players.
pub const PLAYERS: usize = 16;
/// Number of tracks in the pool.
pub const TRACKS: usize = 32;
/// Number of software channels.
pub const CHANNELS: usize = 16;

const NO_TRACK: u8 = 0xFF;
const SND_BASE: u32 = 0x0400_0400;
/// Initial envelope attenuation (`-92544`, i.e. -723 << 7).
const ENV_SILENT: i32 = -92544;
/// Base timer of PSG and noise notes.
const PSG_TIMER: u16 = 0x1F46;
/// Size of the shared work block modelled (status words, 16 x 16 player variables, tick
/// counters, 16 global variables and room for out-of-range variable indices).
pub const SHARED_WORK_SIZE: usize = 0x800;

/// LFO state (`+0x28` in a channel, parameters only at `+0x18` in a track).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Lfo {
    /// 0 pitch, 1 volume, 2 pan.
    pub target: u8,
    /// Phase step per tick (x 64).
    pub speed: u8,
    /// Depth.
    pub depth: u8,
    /// Range multiplier.
    pub range: u8,
    /// Ticks before the LFO starts.
    pub delay: u16,
    /// Ticks elapsed of the delay.
    pub delay_counter: u16,
    /// Phase (high byte = sine index 0..128).
    pub counter: u16,
}

impl Lfo {
    fn reset_params(&mut self) {
        self.target = 0;
        self.depth = 0;
        self.range = 1;
        self.speed = 0x10;
        self.delay = 0;
    }

    fn value(&self) -> i32 {
        if self.depth == 0 || self.delay_counter < self.delay {
            return 0;
        }
        let s = sin_idx(i32::from(self.counter >> 8));
        (u32::from(self.range) * u32::from(self.depth)).wrapping_mul(s as i32 as u32) as i32
    }

    fn update(&mut self) {
        if self.delay <= self.delay_counter {
            let step = u32::from(self.speed) * 0x40;
            let mut v = (u32::from(self.counter) + step) >> 8;
            while v > 0x7F {
                v -= 0x80;
            }
            self.counter = self.counter.wrapping_add(step as u16);
            self.counter &= 0xFF;
            self.counter |= (v << 8) as u16;
        } else {
            self.delay_counter = self.delay_counter.wrapping_add(1);
        }
    }
}

fn sin_idx(i: i32) -> i8 {
    let t = |k: i32| SINE_TABLE.get(k as usize).copied().unwrap_or(0);
    if i < 0x20 {
        t(i)
    } else if i < 0x40 {
        t(0x40 - i)
    } else if i < 0x60 {
        t(i - 0x40).wrapping_neg()
    } else {
        t(0x80 - i).wrapping_neg()
    }
}

/// The driver's read-only data from the squared-volume table on, as 16-bit words for the
/// volume lookups and as bytes for the attack lookups. Out-of-range indices (volume bytes
/// above 127, attack values above 127) read the tables that follow or precede, as in the
/// retail drivers: layout A is `[squared table][shift table][channel order][attack table]`,
/// layout B (`Variant::linear_db_table`) has the linear-volume table after the squared one.
fn rodata_byte(v: &Variant, k: usize) -> u8 {
    // k: byte offset from the start of the squared table
    if k < 256 {
        let w = if k < 2 {
            v.db_zero
        } else {
            DECIBEL_SQUARE_TABLE[k / 2]
        };
        return w.to_le_bytes()[k % 2];
    }
    v.rodata_tail.get(k - 256).copied().unwrap_or(0)
}

/// Squared-amplitude attenuation for a volume byte (see [`rodata_byte`] for bytes > 127).
fn db(v: &Variant, i: u8) -> i32 {
    if i == 0 {
        return i32::from(v.db_zero);
    }
    if i < 128 {
        return i32::from(DECIBEL_SQUARE_TABLE[i as usize]);
    }
    let o = usize::from(i) * 2;
    i32::from(i16::from_le_bytes([
        rodata_byte(v, o),
        rodata_byte(v, o + 1),
    ]))
}

fn attack_rate(v: &Variant, a: u8) -> u8 {
    if a < 0x6D {
        return 0xFF - a;
    }
    let attack_at = 256 + if v.linear_db_table { 256 } else { 0 } + 20;
    rodata_byte(v, (attack_at as i64 + 0x7F - i64::from(a)) as usize)
}

fn rate_conv(x: u8) -> u16 {
    match x {
        0x7F => 0xFFFF,
        0x7E => 0x3C00,
        x if x < 0x32 => u16::from(x) * 2 + 1,
        x => (0x1E00_i32 / (0x7E - i32::from(x))) as u16,
    }
}

/// `SND_CalcChannelVolume`: attenuation (0.1 dB) to volume byte | data shift << 8.
pub fn calc_channel_volume(db: i32) -> u16 {
    let d = db.clamp(-723, 0);
    let vol = u16::from(VOLUME_TABLE[(d + 723) as usize]);
    let shift = if d < -240 {
        3
    } else if d < -120 {
        2
    } else if d < -60 {
        1
    } else {
        0
    };
    vol | shift << 8
}

/// `SND_CalcTimer`: base timer scaled by a pitch in 1/64 semitones (768 per octave).
pub fn calc_timer(timer: u16, pitch: i32) -> u16 {
    let mut octave: i32 = 0;
    let mut p = pitch.wrapping_neg();
    while p < 0 {
        octave -= 1;
        p += 0x300;
    }
    while p > 0x2FF {
        octave += 1;
        p -= 0x300;
    }
    let r = u64::from(timer) * (u64::from(PITCH_TABLE[p as usize]) + 0x10000);
    let shift = octave - 16;
    let r = if shift <= 0 {
        let n = (-shift) as u32;
        if n >= 64 {
            0
        } else {
            r >> n
        }
    } else {
        if shift > 31 {
            return 0xFFFF;
        }
        if r == 0 {
            0
        } else {
            return 0xFFFF;
        }
    };
    if r < 0x10 {
        0x10
    } else if r > 0xFFFF {
        0xFFFF
    } else {
        r as u16
    }
}

/// One software channel (`0x54` bytes in the driver).
#[derive(Debug, Clone, Copy, Default)]
#[non_exhaustive]
pub struct ExChannel {
    /// Hardware channel number.
    pub id: u8,
    /// 0 PCM, 1 PSG, 2 noise.
    pub kind: u8,
    /// Envelope stage: 0 attack, 1 decay, 2 sustain, 3 release.
    pub env_status: u8,
    /// Allocated and sounding.
    pub active: bool,
    /// Started this tick (hardware start pending).
    pub start: bool,
    /// Sweep advances in the channel stage (otherwise in the track step).
    pub auto_sweep: bool,
    /// Register sync flags: 1 start, 2 stop, 4 timer, 8 volume, 0x10 pan.
    pub sync: u8,
    /// Pan range (127 = full).
    pub pan_range: u8,
    /// Key the sample sounds at its own rate.
    pub original_key: u8,
    /// Extra volume (track + player faders), 0.1 dB.
    pub user_decay2: i16,
    /// Key.
    pub key: u8,
    /// Velocity.
    pub velocity: u8,
    /// Instrument pan - 64.
    pub init_pan: i8,
    /// Track pan.
    pub user_pan: i8,
    /// Track volume (player + track volumes), 0.1 dB.
    pub user_decay: i16,
    /// Track pitch (bend + extra), 1/64 semitone.
    pub user_pitch: i16,
    /// Envelope attenuation (x 128).
    pub env_decay: i32,
    /// Sweep position.
    pub sweep_counter: i32,
    /// Sweep length.
    pub sweep_length: i32,
    /// Attack rate.
    pub attack: u8,
    /// Sustain level.
    pub sustain: u8,
    /// Decay rate.
    pub decay: u16,
    /// Release rate.
    pub release: u16,
    /// Allocation priority.
    pub prio: u8,
    /// Hardware pan.
    pub pan: u8,
    /// Hardware volume | shift << 8.
    pub volume: u16,
    /// Hardware timer.
    pub timer: u16,
    /// LFO.
    pub lfo: Lfo,
    /// Sweep pitch.
    pub sweep_pitch: i16,
    /// Remaining note length in ticks (-1 = until released).
    pub length: i32,
    /// Wave format (PCM8/PCM16/ADPCM).
    pub wave_format: u8,
    /// Wave loop flag.
    pub wave_loop: u8,
    /// Wave sample rate.
    pub wave_rate: u16,
    /// Base timer (wave header, or 0x1F46 for PSG / noise).
    pub base_timer: u16,
    /// Loop start in words.
    pub loop_start: u16,
    /// Loop length in words.
    pub loop_len: u32,
    /// Wave data address (PCM) or duty (PSG).
    pub data: u32,
    /// Owning track (the driver's channel callback is set).
    pub owner: Option<u8>,
    /// Next channel of the owning track.
    pub next: Option<u8>,
}

/// One track (`0x40` bytes in the driver).
#[derive(Debug, Clone, Copy, Default)]
#[non_exhaustive]
pub struct Track {
    /// Bit 0 allocated, 1 note-wait, 2 mute, 3 tie, 4 note-finish wait, 5 portamento,
    /// 6 compare result, 7 channel mask locked.
    pub flags: u8,
    /// Pan range (127 = full).
    pub pan_range: u8,
    /// Program.
    pub program: u16,
    /// Volume.
    pub volume: u8,
    /// Expression.
    pub volume2: u8,
    /// Pitch bend.
    pub pitch_bend: i8,
    /// Bend range.
    pub bend_range: u8,
    /// Pan - 64.
    pub pan: i8,
    /// Extra pan.
    pub ext_pan: i8,
    /// Extra volume.
    pub ext_volume: i16,
    /// Extra pitch.
    pub ext_pitch: i16,
    /// Envelope overrides (0xFF = instrument's).
    pub attack: u8,
    /// Decay override.
    pub decay: u8,
    /// Sustain override.
    pub sustain: u8,
    /// Release override.
    pub release: u8,
    /// Channel priority.
    pub priority: u8,
    /// Transpose.
    pub transpose: i8,
    /// Portamento source key.
    pub porta_key: u8,
    /// Portamento time.
    pub porta_time: u8,
    /// Sweep pitch.
    pub sweep_pitch: i16,
    /// LFO parameters.
    pub lfo: Lfo,
    /// Allocatable channel mask.
    pub channel_mask: u16,
    /// Ticks to wait.
    pub wait: i32,
    /// Sequence base address.
    pub base: u32,
    /// Current command address (0 = not running).
    pub ptr: u32,
    /// Call / loop return addresses.
    pub call_stack: [u32; 3],
    /// Loop counters.
    pub loop_count: [u8; 3],
    /// Stack depth.
    pub depth: u8,
    /// First channel of this track.
    pub channels: Option<u8>,
}

/// One sequence player (`0x24` bytes in the driver).
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct Player {
    /// Allocated / playing.
    pub active: bool,
    /// Started (prepared players wait for start).
    pub started: bool,
    /// Paused.
    pub paused: bool,
    /// Player number.
    pub id: u8,
    /// Priority.
    pub prio: u8,
    /// Volume.
    pub volume: u8,
    /// Extra volume (0.1 dB).
    pub ext_volume: i16,
    /// Track numbers (0xFF = none).
    pub tracks: [u8; 16],
    /// Tempo.
    pub tempo: u16,
    /// Tempo ratio (0x100 = 1).
    pub tempo_ratio: u16,
    /// Tempo accumulator.
    pub tempo_counter: u16,
    /// Bank address.
    pub bank: u32,
}

impl Default for Player {
    fn default() -> Self {
        Self {
            active: false,
            started: false,
            paused: false,
            id: 0,
            prio: 0,
            volume: 0,
            ext_volume: 0,
            tracks: [NO_TRACK; 16],
            tempo: 0,
            tempo_ratio: 0,
            tempo_counter: 0,
            bank: 0,
        }
    }
}

/// Instrument parameters as the bank lookup returns them.
#[derive(Debug, Clone, Copy, Default)]
struct Inst {
    kind: u8,
    a: u16,
    b: u16,
    key: u8,
    attack: u8,
    decay: u8,
    sustain: u8,
    release: u8,
    pan: u8,
}

/// The ARM7 sound driver state.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Driver {
    /// Behaviour switches.
    pub variant: Variant,
    /// Players.
    pub players: [Player; PLAYERS],
    /// Track pool.
    pub tracks: [Track; TRACKS],
    /// Software channels.
    pub channels: [ExChannel; CHANNELS],
    /// Random state.
    pub rand: u32,
    /// Channels locked against allocation (strong, weak).
    pub lock: [u32; 2],
    /// Master pan (-1 = per channel).
    pub master_pan: i32,
    /// Shared work block (player status, variables, tick counters).
    pub shared: [u8; SHARED_WORK_SIZE],
    /// A track executed more than [`COMMAND_LIMIT`] commands in one step (a loop without
    /// waits; the retail driver never returns from such a step). The track was stopped.
    pub runaway: bool,
}

/// Commands one track may execute in one step before it counts as a runaway loop. This is
/// the only bound of this port that the retail driver does not have; no sequence of the
/// corpus that the retail driver finishes comes near it.
pub const COMMAND_LIMIT: u32 = 1 << 20;

impl Driver {
    /// A driver after its init calls (channel, sequencer and alarm init).
    pub fn new(variant: Variant) -> Self {
        let mut d = Self {
            variant,
            players: [Player::default(); PLAYERS],
            tracks: [Track::default(); TRACKS],
            channels: [ExChannel::default(); CHANNELS],
            rand: 0x1234_5678,
            lock: [0; 2],
            master_pan: -1,
            shared: [0; SHARED_WORK_SIZE],
            runaway: false,
        };
        for (i, c) in d.channels.iter_mut().enumerate() {
            c.id = i as u8;
        }
        for (i, p) in d.players.iter_mut().enumerate() {
            p.id = i as u8;
        }
        d
    }

    // ------------------------------------------------------------------ shared work
    fn sh_r16(&self, o: usize) -> i16 {
        if o + 1 < SHARED_WORK_SIZE {
            i16::from_le_bytes([self.shared[o], self.shared[o + 1]])
        } else {
            0
        }
    }

    fn sh_w16(&mut self, o: usize, v: i16) {
        if o + 1 < SHARED_WORK_SIZE {
            self.shared[o..o + 2].copy_from_slice(&v.to_le_bytes());
        }
    }

    fn sh_r32(&self, o: usize) -> u32 {
        u32::from_le_bytes([
            self.shared[o],
            self.shared[o + 1],
            self.shared[o + 2],
            self.shared[o + 3],
        ])
    }

    fn sh_w32(&mut self, o: usize, v: u32) {
        self.shared[o..o + 4].copy_from_slice(&v.to_le_bytes());
    }

    fn var_offset(&self, player: usize, idx: u8) -> usize {
        if idx < 16 {
            usize::from(self.players[player].id) * 0x24 + 0x20 + usize::from(idx) * 2
        } else {
            0x260 + (usize::from(idx) - 16) * 2
        }
    }

    /// `SND_CalcRandom`.
    pub fn calc_random(&mut self) -> u16 {
        self.rand = self
            .rand
            .wrapping_mul(0x0019_660D)
            .wrapping_add(0x3C6E_F35F);
        (self.rand >> 16) as u16
    }

    // ------------------------------------------------------------------ hardware writes
    fn stop_channel(hw: &mut Hardware, ch: usize) {
        let a = SND_BASE + ch as u32 * 16;
        let v = hw.read32(a) & 0x7FFF_FFFF;
        hw.write32(a, v);
    }

    fn set_channel_pan(&self, hw: &mut Hardware, ch: usize, pan: u8) {
        let p = if self.master_pan >= 0 {
            self.master_pan as u8
        } else {
            pan
        };
        hw.write8(SND_BASE + ch as u32 * 16 + 2, p);
    }

    fn eff_pan(&self, pan: u32) -> u32 {
        if self.master_pan >= 0 {
            self.master_pan as u32
        } else {
            pan
        }
    }

    /// `SND_UpdateExChannel`: write the sync'd register changes, then start the channels.
    pub fn update_channels(&mut self, hw: &mut Hardware) {
        for ch in 0..CHANNELS {
            let c = self.channels[ch];
            if c.sync == 0 {
                continue;
            }
            let a = SND_BASE + ch as u32 * 16;
            if c.sync & 2 != 0 {
                Self::stop_channel(hw, ch);
            }
            if c.sync & 1 != 0 {
                let vol = u32::from(c.volume & 0xFF);
                let shift = u32::from(c.volume >> 8);
                let pan = self.eff_pan(u32::from(c.pan));
                match c.kind {
                    0 => {
                        let lp = if c.wave_loop != 0 { 1 } else { 2 };
                        hw.write32(
                            a,
                            vol | u32::from(c.wave_format) << 29
                                | lp << 27
                                | pan << 16
                                | shift << 8,
                        );
                        hw.write16(a + 8, c.timer.wrapping_neg());
                        hw.write16(a + 10, c.loop_start);
                        hw.write32(a + 12, c.loop_len);
                        hw.write32(a + 4, c.data);
                    }
                    1 => {
                        hw.write32(a, vol | c.data << 24 | 0x6000_0000 | pan << 16 | shift << 8);
                        hw.write16(a + 8, c.timer.wrapping_neg());
                    }
                    2 => {
                        hw.write32(a, vol | pan << 16 | 0x6000_0000 | shift << 8);
                        hw.write16(a + 8, c.timer.wrapping_neg());
                    }
                    _ => {}
                }
            } else {
                if c.sync & 4 != 0 {
                    hw.write16(a + 8, c.timer.wrapping_neg());
                }
                if c.sync & 8 != 0 {
                    hw.write16(a, (c.volume & 0xFF) | (c.volume >> 8) << 8);
                }
                if c.sync & 0x10 != 0 {
                    self.set_channel_pan(hw, ch, c.pan);
                }
            }
        }
        #[allow(clippy::needless_range_loop)] // the index is also the channel number
        for ch in 0..CHANNELS {
            let c = &mut self.channels[ch];
            if c.sync != 0 {
                if c.sync & 1 != 0 {
                    let a = SND_BASE + ch as u32 * 16 + 3;
                    let v = hw.read8(a) | 0x80;
                    hw.write8(a, v);
                }
                c.sync = 0;
            }
        }
    }

    // ------------------------------------------------------------------ channel stage
    fn envelope(v: &Variant, c: &mut ExChannel, periodic: bool) -> i32 {
        if periodic {
            match c.env_status {
                0 => {
                    let t = ((c.env_decay.wrapping_neg()) as u32).wrapping_mul(u32::from(c.attack))
                        as i32
                        >> 8;
                    c.env_decay = t.wrapping_neg();
                    if c.env_decay == 0 {
                        c.env_status = 1;
                    }
                }
                1 => {
                    let target = db(v, c.sustain);
                    c.env_decay = c.env_decay.wrapping_sub(i32::from(c.decay));
                    if c.env_decay <= target * 0x80 {
                        c.env_decay = target << 7;
                        c.env_status = 2;
                    }
                }
                3 => {
                    c.env_decay = c.env_decay.wrapping_sub(i32::from(c.release));
                }
                _ => {}
            }
        }
        c.env_decay >> 7
    }

    fn sweep(c: &mut ExChannel, periodic: bool, always: bool) -> i32 {
        if c.sweep_pitch == 0 || c.sweep_counter >= c.sweep_length {
            return 0;
        }
        let r = (i64::from(c.sweep_pitch) * i64::from(c.sweep_length - c.sweep_counter))
            / i64::from(c.sweep_length);
        if periodic && (c.auto_sweep || always) {
            c.sweep_counter += 1;
        }
        r as i32
    }

    /// The driver's channel callback. `status` 1: the channel ended (priority 0, callback
    /// cleared); 3: its note length ran out in the channel stage (oldest drivers: priority 1,
    /// callback cleared); 0: it was taken by another note. It always leaves its track's list.
    fn release_channel_callback(&mut self, ch: usize, status: u32) {
        let Some(owner) = self.channels[ch].owner else {
            if status == 1 {
                self.channels[ch].prio = 0;
            }
            return;
        };
        if status == 1 || status == 3 {
            self.channels[ch].prio = if status == 1 { 0 } else { 1 };
            self.channels[ch].owner = None;
        }
        let t = usize::from(owner);
        let mut cur = self.tracks[t].channels;
        if cur == Some(ch as u8) {
            self.tracks[t].channels = self.channels[ch].next;
            return;
        }
        while let Some(i) = cur {
            let nx = self.channels[usize::from(i)].next;
            if nx.is_none() {
                return;
            }
            if nx == Some(ch as u8) {
                self.channels[usize::from(i)].next = self.channels[ch].next;
                return;
            }
            cur = nx;
        }
    }

    fn channel_ended(&mut self, ch: usize) {
        if self.channels[ch].owner.is_some() {
            self.release_channel_callback(ch, 1);
        } else {
            self.channels[ch].prio = 0;
        }
        self.channels[ch].volume = 0;
        self.channels[ch].active = false;
    }

    /// `SND_ExChannelMain`.
    pub fn channel_main(&mut self, periodic: bool, hw: &Hardware) {
        let v = self.variant;
        for ch in 0..CHANNELS {
            if !self.channels[ch].active {
                continue;
            }
            if self.channels[ch].start {
                self.channels[ch].sync |= 1;
                self.channels[ch].start = false;
            } else if !hw.busy(ch) {
                self.channel_ended(ch);
                continue;
            }
            let c = &mut self.channels[ch];
            let mut vol = db(&v, c.velocity);
            let mut pitch = (i32::from(c.key) - i32::from(c.original_key)) * 0x40;
            vol += Self::envelope(&v, c, periodic);
            pitch += Self::sweep(c, periodic, v.channel_lengths);
            let lv = c.lfo.value();
            let mut lfo = 0i32;
            if lv != 0 {
                let mul: i64 = match c.lfo.target {
                    0 => 64,
                    1 => 60,
                    2 => 64,
                    _ => 1,
                };
                lfo = ((i64::from(lv) * mul) >> 14) as i32;
            }
            if periodic {
                c.lfo.update();
            }
            let mut pan_lfo = 0i32;
            match c.lfo.target {
                0 => pitch += lfo,
                1 => {
                    if !v.volume_clamp {
                        vol += lfo;
                    }
                }
                2 => pan_lfo = lfo,
                _ => {}
            }
            vol += i32::from(c.user_decay) + i32::from(c.user_decay2);
            if v.volume_clamp && c.lfo.target == 1 && vol > -0x8000 {
                vol += lfo;
            }
            pitch += i32::from(c.user_pitch);
            let pan = if v.pan_range {
                let mut p = pan_lfo + i32::from(c.init_pan);
                if c.pan_range != 0x7F {
                    p = (p.wrapping_mul(i32::from(c.pan_range)) + 0x40) >> 7;
                }
                p + i32::from(c.user_pan)
            } else {
                pan_lfo + i32::from(c.user_pan) + i32::from(c.init_pan)
            };
            if c.env_status == 3 && vol <= -723 {
                c.sync = 2;
                self.channel_ended(ch);
                continue;
            }
            let c = &mut self.channels[ch];
            let volume = calc_channel_volume(vol);
            let mut timer = calc_timer(c.base_timer, pitch);
            if c.kind == 1 {
                timer &= 0xFFFC;
            }
            let pan = (pan + 0x40).clamp(0, 0x7F) as u8;
            if volume != c.volume {
                c.volume = volume;
                c.sync |= 8;
            }
            if timer != c.timer {
                c.timer = timer;
                c.sync |= 4;
            }
            if pan != c.pan {
                c.pan = pan;
                c.sync |= 0x10;
            }
            if v.channel_lengths && periodic && c.length > 0 {
                c.length -= 1;
                if c.length == 0 {
                    if c.owner.is_some() {
                        self.release_channel_callback(ch, 3);
                    } else {
                        self.channels[ch].prio = 1;
                    }
                    self.channels[ch].env_status = 3;
                }
            }
        }
    }

    // ------------------------------------------------------------------ channel allocation
    fn eff_volume(c: &ExChannel) -> i32 {
        i32::from((c.volume & 0xFF) << 4) >> SHIFT_TABLE[usize::from((c.volume >> 8) & 3)]
    }

    fn alloc_channel(&mut self, mask: u32, prio: i32, strong: bool, owner: u8) -> Option<usize> {
        let mut mask = mask & !self.lock[1];
        if !strong {
            mask &= !self.lock[0];
        }
        let mut best: Option<usize> = None;
        for &ch in CHANNEL_ORDER.iter() {
            let ch = usize::from(ch);
            if mask & (1 << ch) == 0 {
                continue;
            }
            match best {
                None => best = Some(ch),
                Some(b) => {
                    let (cp, bp) = (self.channels[ch].prio, self.channels[b].prio);
                    if cp <= bp {
                        if cp != bp {
                            best = Some(ch);
                        } else {
                            let vb = Self::eff_volume(&self.channels[b]);
                            let vc = Self::eff_volume(&self.channels[ch]);
                            // compare(best, cand) < 0  <=>  best louder than the candidate
                            if vb > vc {
                                best = Some(ch);
                            }
                        }
                    }
                }
            }
        }
        let b = best?;
        if prio < i32::from(self.channels[b].prio) {
            return None;
        }
        if self.channels[b].owner.is_some() {
            self.release_channel_callback(b, 0);
        }
        let c = &mut self.channels[b];
        c.sync = 2;
        c.active = false;
        // channel init
        c.next = None;
        c.owner = Some(owner);
        c.length = 0;
        c.prio = prio as u8;
        c.volume = 0x7F;
        c.start = false;
        c.auto_sweep = true;
        c.key = 0x3C;
        c.original_key = 0x3C;
        c.velocity = 0x7F;
        c.init_pan = 0;
        c.user_decay = 0;
        c.user_decay2 = 0;
        c.user_pitch = 0;
        c.user_pan = 0;
        c.pan_range = 0x7F;
        c.sweep_pitch = 0;
        c.sweep_length = 0;
        c.sweep_counter = 0;
        c.attack = 0x7F;
        c.decay = 0x7F;
        c.sustain = 0x7F;
        c.release = 0x7F;
        if self.variant.pan_range {
            c.attack = 0;
            c.decay = 0xFFFF;
            c.release = 0xFFFF;
        }
        c.lfo.reset_params();
        Some(b)
    }

    fn start_ex(c: &mut ExChannel, length: i32) {
        c.env_decay = ENV_SILENT;
        c.env_status = 0;
        c.length = length;
        c.lfo.counter = 0;
        c.lfo.delay_counter = 0;
        c.start = true;
        c.active = true;
    }

    // ------------------------------------------------------------------ bank
    fn bank_lookup(&self, mem: &Memory, bank: u32, program: i32, key: i32) -> Option<Inst> {
        if program < 0 || program as u32 >= mem.read32(bank.wrapping_add(0x38)) {
            return None;
        }
        let w = mem.read32(bank.wrapping_add(0x3C + program as u32 * 4));
        let kind = w as u8;
        let off = bank.wrapping_add(w >> 8);
        let rd = |a: u32| -> Inst {
            Inst {
                kind: 0,
                a: mem.read16(a),
                b: mem.read16(a.wrapping_add(2)),
                key: mem.read8(a.wrapping_add(4)),
                attack: mem.read8(a.wrapping_add(5)),
                decay: mem.read8(a.wrapping_add(6)),
                sustain: mem.read8(a.wrapping_add(7)),
                release: mem.read8(a.wrapping_add(8)),
                pan: mem.read8(a.wrapping_add(9)),
            }
        };
        let max_simple = if self.variant.inst_kind5 { 5 } else { 4 };
        match kind {
            1..=5 if kind <= max_simple => {
                let mut i = rd(off);
                i.kind = kind;
                Some(i)
            }
            0x10 => {
                let lo = i32::from(mem.read8(off));
                let hi = i32::from(mem.read8(off.wrapping_add(1)));
                if key < lo || hi < key {
                    return None;
                }
                let e = off.wrapping_add(((key - lo) * 12) as u32 + 2);
                let mut i = rd(e.wrapping_add(2));
                i.kind = mem.read8(e);
                Some(i)
            }
            0x11 => {
                let mut k = 0u32;
                while i32::from(mem.read8(off.wrapping_add(k))) < key {
                    k += 1;
                    if k > 7 {
                        return None;
                    }
                }
                let e = off.wrapping_add(8 + k * 12);
                let mut i = rd(e.wrapping_add(2));
                i.kind = mem.read8(e);
                Some(i)
            }
            _ => None,
        }
    }

    fn wave_address(&self, mem: &Memory, bank: u32, slot: u16, index: u16) -> u32 {
        let arc = mem.read32(bank.wrapping_add(0x18 + u32::from(slot) * 8));
        if arc == 0 || u32::from(index) >= mem.read32(arc.wrapping_add(0x38)) {
            return 0;
        }
        let off = mem.read32(arc.wrapping_add(0x3C + u32::from(index) * 4));
        if self.variant.absolute_wave_offsets {
            if off == 0 {
                0
            } else if off < 0x0200_0000 {
                arc.wrapping_add(off)
            } else {
                off
            }
        } else {
            arc.wrapping_add(off)
        }
    }

    fn set_release(c: &mut ExChannel, r: u8) {
        c.release = rate_conv(r);
    }

    #[allow(clippy::too_many_arguments)] // mirrors the driver routine's parameter list
    fn inst_setup(
        &mut self,
        mem: &Memory,
        ch: usize,
        key: u8,
        vel: u8,
        length: i32,
        bank: u32,
        inst: &Inst,
    ) -> bool {
        let (mut length, mut release) = (length, inst.release);
        if self.variant.release_disable && inst.release == 0xFF {
            length = -1;
            release = 0;
        }
        let ok = match inst.kind {
            1 | 4 => {
                let wave = if inst.kind == 1 {
                    self.wave_address(mem, bank, inst.b, inst.a)
                } else {
                    u32::from(inst.a) | u32::from(inst.b) << 16
                };
                if wave == 0 {
                    false
                } else {
                    let c = &mut self.channels[ch];
                    c.kind = 0;
                    c.wave_format = mem.read8(wave);
                    c.wave_loop = mem.read8(wave.wrapping_add(1));
                    c.wave_rate = mem.read16(wave.wrapping_add(2));
                    c.base_timer = mem.read16(wave.wrapping_add(4));
                    c.loop_start = mem.read16(wave.wrapping_add(6));
                    c.loop_len = mem.read32(wave.wrapping_add(8));
                    c.data = wave.wrapping_add(0xC);
                    Self::start_ex(c, length);
                    true
                }
            }
            2 => {
                let c = &mut self.channels[ch];
                if (8..14).contains(&c.id) {
                    c.kind = 1;
                    c.data = u32::from(inst.a);
                    c.base_timer = PSG_TIMER;
                    Self::start_ex(c, length);
                    true
                } else {
                    false
                }
            }
            3 => {
                let c = &mut self.channels[ch];
                if (14..16).contains(&c.id) {
                    c.kind = 2;
                    c.base_timer = PSG_TIMER;
                    Self::start_ex(c, length);
                    true
                } else {
                    false
                }
            }
            _ => false,
        };
        if ok {
            let c = &mut self.channels[ch];
            c.key = key;
            c.original_key = inst.key;
            c.velocity = vel;
            c.attack = attack_rate(&self.variant, inst.attack);
            c.decay = rate_conv(inst.decay);
            c.sustain = inst.sustain;
            Self::set_release(c, release);
            c.init_pan = inst.pan.wrapping_sub(0x40) as i8;
        }
        ok
    }

    // ------------------------------------------------------------------ tracks
    fn track_init(&mut self, t: usize) {
        let pr = self.variant.pan_range;
        let tr = &mut self.tracks[t];
        let flags = (tr.flags & 1) | 0x42;
        let (call_stack, loop_count) = (tr.call_stack, tr.loop_count);
        *tr = Track::default();
        tr.flags = flags;
        tr.call_stack = call_stack;
        tr.loop_count = loop_count;
        tr.priority = 0x40;
        tr.volume = 0x7F;
        tr.volume2 = 0x7F;
        tr.attack = 0xFF;
        tr.decay = 0xFF;
        tr.sustain = 0xFF;
        tr.release = 0xFF;
        if pr {
            tr.pan_range = 0x7F;
        }
        tr.bend_range = 2;
        tr.porta_key = 0x3C;
        tr.channel_mask = 0xFFFF;
        tr.lfo.reset_params();
    }

    fn alloc_track(&mut self) -> Option<usize> {
        #[allow(clippy::needless_range_loop)] // the index is also the track number
        for t in 0..TRACKS {
            if self.tracks[t].flags & 1 == 0 {
                self.tracks[t].flags |= 1;
                return Some(t);
            }
        }
        None
    }

    fn get_track(&self, player: usize, i: usize) -> Option<usize> {
        if i >= 16 {
            return None;
        }
        let n = self.players[player].tracks[i];
        if n == NO_TRACK {
            None
        } else {
            Some(usize::from(n))
        }
    }

    fn track_update(&mut self, t: usize, player: usize, release: bool) {
        let v = &self.variant;
        let tr = self.tracks[t];
        let p = self.players[player];
        if v.channel_lengths {
            // oldest drivers: one volume sum (faders included), every channel, no release here
            let vol = (p.ext_volume as i32
                + i32::from(tr.ext_volume)
                + db(v, p.volume)
                + db(v, tr.volume)
                + db(v, tr.volume2)) as i16;
            let pan = (i32::from(tr.pan) + i32::from(tr.ext_pan)).clamp(-0x80, 0x7F);
            let bend = (i32::from(tr.pitch_bend) as u32)
                .wrapping_mul(u32::from(tr.bend_range))
                .wrapping_mul(0x40) as i32
                >> 7;
            let pitch = (i32::from(tr.ext_pitch) + bend) as i16;
            let mut cur = tr.channels;
            while let Some(ci) = cur {
                let c = &mut self.channels[usize::from(ci)];
                c.user_decay = vol;
                c.user_pitch = pitch;
                c.user_pan = pan as i8;
                c.lfo.target = tr.lfo.target;
                c.lfo.speed = tr.lfo.speed;
                c.lfo.depth = tr.lfo.depth;
                c.lfo.range = tr.lfo.range;
                c.lfo.delay = tr.lfo.delay;
                cur = c.next;
            }
            return;
        }
        let mut vol = db(v, p.volume) + db(v, tr.volume) + db(v, tr.volume2);
        let mut vol2 = i32::from(tr.ext_volume) + i32::from(p.ext_volume);
        let mut pan = i32::from(tr.pan);
        if v.pan_range && tr.pan_range != 0x7F {
            pan = (pan * i32::from(tr.pan_range) + 0x40) >> 7;
        }
        if v.volume_clamp {
            vol = vol.max(-0x8000);
            vol2 = vol2.max(-0x8000);
        }
        pan = (pan + i32::from(tr.ext_pan)).clamp(-0x80, 0x7F);
        let bend = (i32::from(tr.pitch_bend) as u32)
            .wrapping_mul(u32::from(tr.bend_range))
            .wrapping_mul(0x40) as i32
            >> 7;
        let pitch = (i32::from(tr.ext_pitch) + bend) as i16;
        let mut cur = tr.channels;
        while let Some(ci) = cur {
            let c = &mut self.channels[usize::from(ci)];
            c.user_decay2 = vol2 as i16;
            if c.env_status != 3 {
                c.user_decay = vol as i16;
                c.user_pitch = pitch;
                c.user_pan = pan as i8;
                if v.pan_range {
                    c.pan_range = tr.pan_range;
                }
                c.lfo.target = tr.lfo.target;
                c.lfo.speed = tr.lfo.speed;
                c.lfo.depth = tr.lfo.depth;
                c.lfo.range = tr.lfo.range;
                c.lfo.delay = tr.lfo.delay;
                if c.length == 0 && release {
                    c.prio = 1;
                    c.env_status = 3;
                }
            }
            cur = c.next;
        }
    }

    fn track_release(&mut self, t: usize, player: usize, release: i32) {
        self.track_update(t, player, false);
        if self.variant.channel_lengths {
            let mut cur = self.tracks[t].channels;
            while let Some(ci) = cur {
                let c = &mut self.channels[usize::from(ci)];
                if c.active {
                    if release >= 0 {
                        Self::set_release(c, release as u8);
                    }
                    c.prio = 1;
                    c.env_status = 3;
                }
                c.owner = None;
                cur = c.next;
            }
            self.tracks[t].channels = None;
            return;
        }
        let mut cur = self.tracks[t].channels;
        while let Some(ci) = cur {
            let c = &mut self.channels[usize::from(ci)];
            if c.active {
                if release >= 0 {
                    Self::set_release(c, release as u8);
                }
                c.prio = 1;
                c.env_status = 3;
            }
            cur = c.next;
        }
    }

    fn track_free_channels(&mut self, t: usize) {
        let mut cur = self.tracks[t].channels;
        while let Some(ci) = cur {
            let c = &mut self.channels[usize::from(ci)];
            c.owner = None;
            cur = c.next;
        }
        self.tracks[t].channels = None;
    }

    fn release_track_slot(&mut self, player: usize, i: usize) {
        if let Some(t) = self.get_track(player, i) {
            self.track_release(t, player, -1);
            self.track_free_channels(t);
            self.tracks[t].flags &= !1;
            self.players[player].tracks[i] = NO_TRACK;
        }
    }

    fn player_stop(&mut self, player: usize) {
        for i in 0..16 {
            self.release_track_slot(player, i);
        }
        self.players[player].active = false;
        self.players[player].started = false;
    }

    // ------------------------------------------------------------------ sequence reading
    fn read8(mem: &Memory, tr: &mut Track) -> u8 {
        let v = mem.read8(tr.ptr);
        tr.ptr = tr.ptr.wrapping_add(1);
        v
    }

    fn read16(mem: &Memory, tr: &mut Track) -> u16 {
        let a = Self::read8(mem, tr);
        let b = Self::read8(mem, tr);
        u16::from(a) | u16::from(b) << 8
    }

    fn read24(mem: &Memory, tr: &mut Track) -> u32 {
        let a = Self::read8(mem, tr);
        let b = Self::read8(mem, tr);
        let c = Self::read8(mem, tr);
        u32::from(a) | u32::from(b) << 8 | u32::from(c) << 16
    }

    fn read_varlen(mem: &Memory, tr: &mut Track) -> u32 {
        let mut v = 0u32;
        loop {
            let b = Self::read8(mem, tr);
            v = u32::from(b & 0x7F) | v << 7;
            if b & 0x80 == 0 {
                return v;
            }
        }
    }

    /// Argument reader: 0 u8, 1 16-bit, 2 variable length, 3 random range, 4 variable.
    fn read_arg(&mut self, mem: &Memory, t: usize, player: usize, kind: u8, last: i32) -> i32 {
        let mut tr = self.tracks[t];
        let r = match kind {
            0 => i32::from(Self::read8(mem, &mut tr)),
            1 => i32::from(Self::read16(mem, &mut tr)),
            2 => Self::read_varlen(mem, &mut tr) as i32,
            3 => {
                let lo = i32::from(Self::read16(mem, &mut tr) as i16);
                let hi = i32::from(Self::read16(mem, &mut tr) as i16);
                self.tracks[t] = tr;
                let r = i32::from(self.calc_random());
                return (r.wrapping_mul(hi - lo + 1) >> 16) + lo;
            }
            4 => {
                let idx = Self::read8(mem, &mut tr);
                let o = self.var_offset(player, idx);
                i32::from(self.sh_r16(o))
            }
            _ => last,
        };
        self.tracks[t] = tr;
        r
    }

    fn note_on(&mut self, mem: &Memory, t: usize, player: usize, key: i32, vel: u8, length: i32) {
        let tr = self.tracks[t];
        let mut length = length;
        if self.variant.channel_lengths {
            // oldest drivers: the length becomes driver ticks at the current tempo, rounded up
            let p = self.players[player];
            let step = ((u32::from(p.tempo) * u32::from(p.tempo_ratio)) >> 8) as i32;
            length = if step == 0 {
                0
            } else {
                length
                    .wrapping_mul(240)
                    .wrapping_add(step - 1)
                    .wrapping_div(step)
            };
        }
        let mut ch: Option<usize> = None;
        if tr.flags & 8 != 0 {
            if let Some(c) = tr.channels {
                let c = usize::from(c);
                self.channels[c].key = key as u8;
                self.channels[c].velocity = vel;
                ch = Some(c);
            }
        }
        let ch = match ch {
            Some(c) => c,
            None => {
                let bank = self.players[player].bank;
                let Some(inst) = self.bank_lookup(mem, bank, i32::from(tr.program), key) else {
                    return;
                };
                let mask: u32 = match inst.kind {
                    1 | 4 => 0xFFFF,
                    2 => 0x3F00,
                    3 => 0xC000,
                    _ => return,
                };
                let prio = i32::from(self.players[player].prio) + i32::from(tr.priority);
                let Some(c) = self.alloc_channel(
                    mask & u32::from(tr.channel_mask),
                    prio,
                    tr.flags & 0x80 != 0,
                    t as u8,
                ) else {
                    return;
                };
                let len = if tr.flags & 8 != 0 {
                    if self.variant.channel_lengths {
                        0
                    } else {
                        -1
                    }
                } else {
                    length
                };
                if !self.inst_setup(mem, c, key as u8, vel, len, bank, &inst) {
                    self.channels[c].prio = 0;
                    self.channels[c].owner = None;
                    return;
                }
                self.channels[c].next = self.tracks[t].channels;
                self.tracks[t].channels = Some(c as u8);
                c
            }
        };
        let tr = self.tracks[t];
        let c = &mut self.channels[ch];
        if tr.attack != 0xFF {
            c.attack = attack_rate(&self.variant, tr.attack);
        }
        if tr.decay != 0xFF {
            c.decay = rate_conv(tr.decay);
        }
        if tr.sustain != 0xFF {
            c.sustain = tr.sustain;
        }
        if tr.release != 0xFF {
            c.release = rate_conv(tr.release);
        }
        c.sweep_pitch = tr.sweep_pitch;
        if tr.flags & 0x20 != 0 {
            let d = ((u32::from(tr.porta_key).wrapping_sub(key as u32)) << 22) as i32 >> 16;
            c.sweep_pitch = c.sweep_pitch.wrapping_add(d as i16);
        }
        if tr.porta_time == 0 {
            c.sweep_length = length;
            if !self.variant.channel_lengths {
                c.auto_sweep = false;
            }
        } else {
            let sp = i32::from(c.sweep_pitch).abs();
            let pt = u32::from(tr.porta_time);
            c.sweep_length = ((pt * pt).wrapping_mul(sp as u32) as i32) >> 11;
        }
        c.sweep_counter = 0;
    }

    /// One step of one track. Returns false when the track ended (`0xFF`).
    fn track_step(&mut self, mem: &Memory, t: usize, player: usize, play: bool) -> bool {
        // per-tick channel counters (the oldest drivers count in the channel stage)
        let mut cur = if self.variant.channel_lengths {
            None
        } else {
            self.tracks[t].channels
        };
        while let Some(ci) = cur {
            let c = &mut self.channels[usize::from(ci)];
            if c.length > 0 {
                c.length -= 1;
            }
            if !c.auto_sweep && c.sweep_counter < c.sweep_length {
                c.sweep_counter += 1;
            }
            cur = c.next;
        }
        if self.tracks[t].flags & 0x10 != 0 {
            if self.tracks[t].channels.is_some() {
                return true;
            }
            self.tracks[t].flags &= !0x10;
        }
        if self.tracks[t].wait > 0 {
            self.tracks[t].wait -= 1;
            if self.tracks[t].wait > 0 {
                return true;
            }
        }
        let mut steps = 0u32;
        while self.tracks[t].wait == 0 && self.tracks[t].flags & 0x10 == 0 {
            steps += 1;
            if steps > COMMAND_LIMIT {
                self.runaway = true;
                return false;
            }
            let mut run = true;
            let mut use_type = false;
            let mut ty = 0u8;
            let mut tr = self.tracks[t];
            let mut cmd = Self::read8(mem, &mut tr);
            if cmd == 0xA2 {
                cmd = Self::read8(mem, &mut tr);
                run = tr.flags & 0x40 != 0;
            }
            if cmd == 0xA0 {
                cmd = Self::read8(mem, &mut tr);
                ty = 3;
                use_type = true;
            }
            if cmd == 0xA1 {
                cmd = Self::read8(mem, &mut tr);
                ty = 4;
                use_type = true;
            }
            self.tracks[t] = tr;
            let at = |default: u8| if use_type { ty } else { default };
            if cmd & 0x80 == 0 {
                let mut tr = self.tracks[t];
                let vel = Self::read8(mem, &mut tr);
                self.tracks[t] = tr;
                let len = self.read_arg(mem, t, player, at(2), 0);
                let mut key = i32::from(cmd) + i32::from(self.tracks[t].transpose);
                if !run {
                    continue;
                }
                key = key.clamp(0, 0x7F);
                if self.tracks[t].flags & 4 == 0 && play {
                    let len = if self.variant.channel_lengths || len > 0 {
                        len
                    } else {
                        -1
                    };
                    self.note_on(mem, t, player, key, vel, len);
                }
                self.tracks[t].porta_key = key as u8;
                if self.tracks[t].flags & 2 != 0 {
                    self.tracks[t].wait = len;
                    if len == 0 {
                        self.tracks[t].flags |= 0x10;
                    }
                }
                continue;
            }
            match cmd & 0xF0 {
                0x80 => {
                    let a = self.read_arg(mem, t, player, at(2), 0);
                    if run {
                        if cmd == 0x80 {
                            self.tracks[t].wait = a;
                        } else if cmd == 0x81 && a < 0x10000 {
                            self.tracks[t].program = a as u16;
                        }
                    }
                }
                0x90 => match cmd {
                    0x93 => {
                        let mut tr = self.tracks[t];
                        let n = Self::read8(mem, &mut tr);
                        let off = Self::read24(mem, &mut tr);
                        self.tracks[t] = tr;
                        if run {
                            if let Some(o) = self.get_track(player, usize::from(n)) {
                                if o != t {
                                    self.track_release(o, player, -1);
                                    self.track_free_channels(o);
                                    self.tracks[o].base = self.tracks[t].base;
                                    self.tracks[o].ptr = self.tracks[t].base.wrapping_add(off);
                                }
                            }
                        }
                    }
                    0x94 => {
                        let mut tr = self.tracks[t];
                        let off = Self::read24(mem, &mut tr);
                        if run {
                            tr.ptr = tr.base.wrapping_add(off);
                        }
                        self.tracks[t] = tr;
                    }
                    0x95 => {
                        let mut tr = self.tracks[t];
                        let off = Self::read24(mem, &mut tr);
                        if run && tr.depth < 3 {
                            tr.call_stack[usize::from(tr.depth)] = tr.ptr;
                            tr.depth += 1;
                            tr.ptr = tr.base.wrapping_add(off);
                        }
                        self.tracks[t] = tr;
                    }
                    _ => {}
                },
                0xB0 => {
                    let mut tr = self.tracks[t];
                    let idx = Self::read8(mem, &mut tr);
                    self.tracks[t] = tr;
                    let a = self.read_arg(mem, t, player, at(1), 0) as i16;
                    if run {
                        self.var_op(t, player, cmd, idx, a);
                    }
                }
                0xC0 | 0xD0 => {
                    let a = self.read_arg(mem, t, player, at(0), 0);
                    if run {
                        self.cmd_cx(t, player, cmd, a);
                    }
                }
                0xE0 => {
                    let a = self.read_arg(mem, t, player, at(1), 0) as i16;
                    if run {
                        match cmd {
                            0xE0 => self.tracks[t].lfo.delay = a as u16,
                            0xE1 => self.players[player].tempo = a as u16,
                            0xE3 => self.tracks[t].sweep_pitch = a,
                            _ => {}
                        }
                    }
                }
                0xF0 if run => {
                    let tr = &mut self.tracks[t];
                    match cmd {
                        0xFC => {
                            if tr.depth != 0 {
                                let d = usize::from(tr.depth) - 1;
                                let mut n = tr.loop_count[d];
                                if n != 0 {
                                    n -= 1;
                                    if n == 0 {
                                        tr.depth -= 1;
                                        continue;
                                    }
                                }
                                tr.loop_count[d] = n;
                                tr.ptr = tr.call_stack[d];
                            }
                        }
                        0xFD => {
                            if tr.depth != 0 {
                                tr.depth -= 1;
                                tr.ptr = tr.call_stack[usize::from(tr.depth)];
                            }
                        }
                        0xFF => return false,
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        true
    }

    fn var_op(&mut self, t: usize, player: usize, cmd: u8, idx: u8, a: i16) {
        let o = self.var_offset(player, idx);
        let cur = self.sh_r16(o);
        let set_cmp = |s: &mut Self, b: bool| {
            let f = &mut s.tracks[t].flags;
            *f = (*f & !0x40) | if b { 0x40 } else { 0 };
        };
        let ai = i32::from(a);
        let ci = i32::from(cur);
        match cmd {
            0xB0 => self.sh_w16(o, a),
            0xB1 => self.sh_w16(o, cur.wrapping_add(a)),
            0xB2 => self.sh_w16(o, cur.wrapping_sub(a)),
            0xB3 => self.sh_w16(o, cur.wrapping_mul(a)),
            0xB4 => {
                if a != 0 {
                    self.sh_w16(o, (ci.wrapping_div(ai)) as i16);
                }
            }
            0xB5 => {
                let v = if ai < 0 {
                    ci >> ((-ai) as u32 & 0xFF).min(31)
                } else {
                    let s = (ai as u32) & 0xFF;
                    if s >= 32 {
                        0
                    } else {
                        ci.wrapping_shl(s)
                    }
                };
                self.sh_w16(o, v as i16);
            }
            0xB6 => {
                let neg = ai < 0;
                let range = if neg {
                    i32::from((ai as i16).wrapping_neg())
                } else {
                    ai
                };
                let r = i32::from(self.calc_random());
                let mut v = (r.wrapping_mul(range + 1) >> 16) as i16;
                if neg {
                    v = v.wrapping_neg();
                }
                self.sh_w16(o, v);
            }
            0xB8 => set_cmp(self, ci == ai),
            0xB9 => set_cmp(self, ci >= ai),
            0xBA => set_cmp(self, ci > ai),
            0xBB => set_cmp(self, ci <= ai),
            0xBC => set_cmp(self, ci < ai),
            0xBD => set_cmp(self, ci != ai),
            _ => {}
        }
    }

    fn cmd_cx(&mut self, t: usize, player: usize, cmd: u8, a: i32) {
        let b = a as u8;
        match cmd {
            0xC0 => self.tracks[t].pan = b.wrapping_sub(0x40) as i8,
            0xC1 => self.tracks[t].volume = b,
            0xC2 => self.players[player].volume = b,
            0xC3 => self.tracks[t].transpose = b as i8,
            0xC4 => self.tracks[t].pitch_bend = b as i8,
            0xC5 => self.tracks[t].bend_range = b,
            0xC6 => self.tracks[t].priority = b,
            0xC7 => {
                let f = &mut self.tracks[t].flags;
                *f = (*f & !2) | (b & 1) << 1;
            }
            0xC8 => {
                let f = &mut self.tracks[t].flags;
                *f = (*f & !8) | (b & 1) << 3;
                self.track_release(t, player, -1);
                if self.variant.tie_detaches {
                    self.track_free_channels(t);
                }
            }
            0xC9 => {
                let tr = &mut self.tracks[t];
                tr.porta_key = b.wrapping_add(tr.transpose as u8);
                tr.flags |= 0x20;
                if self.variant.porta_releases {
                    self.track_release(t, player, -1);
                }
            }
            0xCA => self.tracks[t].lfo.depth = b,
            0xCB => self.tracks[t].lfo.speed = b,
            0xCC => self.tracks[t].lfo.target = b,
            0xCD => self.tracks[t].lfo.range = b,
            0xCE => {
                let f = &mut self.tracks[t].flags;
                *f = (*f & !0x20) | (b & 1) << 5;
                if self.variant.porta_releases {
                    self.track_release(t, player, -1);
                }
            }
            0xCF => self.tracks[t].porta_time = b,
            0xD0 => self.tracks[t].attack = b,
            0xD1 => self.tracks[t].decay = b,
            0xD2 => self.tracks[t].sustain = b,
            0xD3 => self.tracks[t].release = b,
            0xD4 => {
                let tr = &mut self.tracks[t];
                if tr.depth < 3 {
                    tr.call_stack[usize::from(tr.depth)] = tr.ptr;
                    tr.loop_count[usize::from(tr.depth)] = b;
                    tr.depth += 1;
                }
            }
            0xD5 => self.tracks[t].volume2 = b,
            0xD7 if self.variant.mute_command => match b {
                0 => self.tracks[t].flags &= !4,
                1 => self.tracks[t].flags |= 4,
                2 => {
                    self.tracks[t].flags |= 4;
                    self.track_release(t, player, -1);
                }
                3 => {
                    self.tracks[t].flags |= 4;
                    self.track_release(t, player, 0x7F);
                    self.track_free_channels(t);
                }
                _ => {}
            },
            _ => {}
        }
    }

    /// All tracks of a player for one sequence tick. Returns true when every track ended.
    fn player_step(&mut self, mem: &Memory, player: usize, play: bool) -> bool {
        let mut running = false;
        for i in 0..16 {
            let Some(t) = self.get_track(player, i) else {
                continue;
            };
            if self.tracks[t].ptr == 0 {
                continue;
            }
            if self.track_step(mem, t, player, play) {
                running = true;
            } else {
                self.release_track_slot(player, i);
            }
        }
        !running
    }

    /// `SND_SeqMain`.
    pub fn seq_main(&mut self, mem: &Memory, periodic: bool) {
        let mut status = 0u32;
        for p in 0..PLAYERS {
            if !self.players[p].active {
                continue;
            }
            if self.variant.prepared_start {
                if self.players[p].started {
                    if periodic && !self.players[p].paused {
                        let mut ticks = 0;
                        while self.players[p].tempo_counter >= 240 {
                            ticks += 1;
                            self.players[p].tempo_counter -= 240;
                        }
                        let mut done = 0u32;
                        while done < ticks {
                            if self.player_step(mem, p, true) {
                                self.player_stop(p);
                                break;
                            }
                            done += 1;
                        }
                        let o = usize::from(self.players[p].id) * 0x24 + 0x40;
                        let tc = self.sh_r32(o).wrapping_add(done);
                        self.sh_w32(o, tc);
                        let pl = &mut self.players[p];
                        pl.tempo_counter = pl.tempo_counter.wrapping_add(
                            ((u32::from(pl.tempo) * u32::from(pl.tempo_ratio)) >> 8) as u16,
                        );
                    }
                    for i in 0..16 {
                        if let Some(t) = self.get_track(p, i) {
                            self.track_update(t, p, true);
                        }
                    }
                }
            } else {
                if periodic && !self.players[p].paused {
                    let mut ticks = 0u32;
                    while self.players[p].tempo_counter >= 240 {
                        self.players[p].tempo_counter -= 240;
                        ticks += 1;
                    }
                    let o = usize::from(self.players[p].id) * 0x24 + 0x40;
                    let tc = self.sh_r32(o).wrapping_add(ticks);
                    self.sh_w32(o, tc);
                    while ticks > 0 {
                        if self.player_step(mem, p, true) {
                            self.player_stop(p);
                            break;
                        }
                        ticks -= 1;
                    }
                    let pl = &mut self.players[p];
                    pl.tempo_counter = pl.tempo_counter.wrapping_add(
                        ((u32::from(pl.tempo) * u32::from(pl.tempo_ratio)) >> 8) as u16,
                    );
                }
                for i in 0..16 {
                    if let Some(t) = self.get_track(p, i) {
                        self.track_update(t, p, true);
                    }
                }
            }
            if self.players[p].active {
                status |= 1 << p;
            }
        }
        self.sh_w32(4, status);
    }

    /// Start a sequence on a player (the command processor's start command): `base` is the
    /// sequence data address, `offset` the start offset into it, `bank` the bank address.
    ///
    /// # Panics
    ///
    /// If `player` is not below [`PLAYERS`].
    pub fn start_seq(&mut self, mem: &Memory, player: usize, base: u32, offset: u32, bank: u32) {
        if self.players[player].active {
            self.player_stop(player);
        }
        let v = self.variant;
        {
            let p = &mut self.players[player];
            p.paused = false;
            p.bank = bank;
            p.tempo = 0x78;
            p.tempo_ratio = 0x100;
            p.tempo_counter = if v.prepared_start { 240 } else { 0 };
            p.volume = 0x7F;
            p.ext_volume = 0;
            p.prio = 0x40;
            p.tracks = [NO_TRACK; 16];
        }
        let id = usize::from(self.players[player].id);
        self.sh_w32(id * 0x24 + 0x40, 0);
        for i in 0..16 {
            self.sh_w16(id * 0x24 + 0x20 + i * 2, -1);
        }
        let Some(t0) = self.alloc_track() else {
            return;
        };
        self.track_init(t0);
        self.tracks[t0].base = base;
        self.tracks[t0].ptr = base.wrapping_add(offset);
        self.players[player].tracks[0] = t0 as u8;
        let mut tr = self.tracks[t0];
        let first = Self::read8(mem, &mut tr);
        if first == 0xFE {
            let mut mask = u32::from(Self::read16(mem, &mut tr));
            self.tracks[t0] = tr;
            let mut i = 1;
            loop {
                mask >>= 1;
                if mask == 0 {
                    break;
                }
                if mask & 1 != 0 {
                    let Some(n) = self.alloc_track() else {
                        break;
                    };
                    self.track_init(n);
                    self.players[player].tracks[i] = n as u8;
                }
                i += 1;
            }
        } else {
            self.tracks[t0] = tr;
            self.tracks[t0].ptr = self.tracks[t0].ptr.wrapping_sub(1);
        }
        self.players[player].active = true;
        self.players[player].started = v.prepared_start;
        let st = self.sh_r32(4) | 1 << player;
        self.sh_w32(4, st);
    }

    /// `SND_UpdateSharedWork`.
    pub fn update_shared_work(&mut self, hw: &Hardware) {
        let m = u32::from(hw.busy_mask());
        let cap =
            u32::from(hw.read8(0x0400_0508) >> 7) | u32::from(hw.read8(0x0400_0509) >> 7) << 1;
        self.shared[8..10].copy_from_slice(&(m as u16).to_le_bytes());
        self.shared[10..12].copy_from_slice(&(cap as u16).to_le_bytes());
    }

    /// Whether a player still runs (false for a player number that does not exist).
    pub fn player_active(&self, player: usize) -> bool {
        self.players.get(player).is_some_and(|p| p.active)
    }
}
