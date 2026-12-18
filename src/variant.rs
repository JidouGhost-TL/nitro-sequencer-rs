//! Driver variants.
//!
//! The ARM7 sound driver changed across NitroSDK and TwlSDK releases. Each [`Variant`] switches
//! one behaviour that differs between retail driver builds; [`Variant::detect`] reads the
//! switches of a game's own build from its ARM7 module, and [`Variant::NITRO_2`] /
//! [`Variant::NITRO_4`] are the two common sets. Every switch was read from our decompiles of
//! the retail drivers and is checked by the byte-exact gate.

/// Behaviour switches of one driver build.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Variant {
    /// Start = prepare + start-prepared (player flags `active | started`); the tempo counter
    /// starts at 240, so the first periodic tick already steps the sequence; the shared tick
    /// counter adds the steps executed. Older drivers start the player at once with the
    /// counter at 0 and add the steps due.
    pub prepared_start: bool,
    /// Tracks and channels carry a pan range (track `+0x01`, channel `+0x04`; 127 = full).
    pub pan_range: bool,
    /// The track volume sum and the extra volume clamp at -0x8000, and the volume LFO is only
    /// applied above -0x8000.
    pub volume_clamp: bool,
    /// `0xC8` (tie) releases the track's channels and detaches them; older drivers only
    /// release.
    pub tie_detaches: bool,
    /// `0xC9` (portamento key) and `0xCE` (portamento switch) release the track's channels
    /// (the oldest drivers only).
    pub porta_releases: bool,
    /// `0xD6` (print variable, no effect) and `0xD7` (mute) exist.
    pub mute_command: bool,
    /// An instrument release of 255 means "no release": the note length becomes -1 (play to
    /// the end of the wave) and the release rate is that of value 0.
    pub release_disable: bool,
    /// Wave-archive offsets at or above `0x0200_0000` are absolute addresses.
    pub absolute_wave_offsets: bool,
    /// The bank lookup accepts instrument type 5 (copied, then not played).
    pub inst_kind5: bool,
    /// Oldest drivers (NitroSDK 2.0 before the 2.0.203 builds): a note's length is converted
    /// to driver ticks at note-on and counted down in the channel stage, which starts the
    /// release; the track volume and faders form one sum; releasing a track always detaches
    /// its channels.
    pub channel_lengths: bool,
    /// Attenuation of volume 0 in the driver's squared-volume table: -723 (0.1 dB, the table's
    /// floor) in older builds, -32768 in later ones.
    pub db_zero: i16,
    /// The driver's read-only data has a linear-volume table (`round(200 * log10(i / 127))`,
    /// -32768 for 0) right after the squared one. Volume bytes above 127 (which the driver
    /// does not range-check) then read that table instead of the shift and channel-order
    /// tables, and attack values above 127 read different bytes.
    ///
    /// This flag also says where the attack table sits in [`Variant::rodata_tail`], so the
    /// two must agree: when setting it by hand, start from the constant that has the same
    /// value ([`Variant::NITRO_4`] true, [`Variant::NITRO_2`] false).
    pub linear_db_table: bool,
    /// The 512 bytes of read-only data that follow the squared-volume table in this build.
    /// The driver does not range-check volume bytes (track volume and expression can wrap
    /// to 128..255 in retail sequences) nor attack values; those read these bytes. Detection
    /// copies them from the ARM7 module; the constants hold the common layouts.
    pub rodata_tail: [u8; 512],
}

/// The common layouts after the squared-volume table: (linear table,) shift table, channel
/// order, attack table, then zeros (the bytes after those differ per build).
const fn tail(linear: bool) -> [u8; 512] {
    let mut t = [0u8; 512];
    let mut o = 0;
    if linear {
        let mut i = 0;
        while i < 128 {
            let w = if i == 0 {
                -32768i16
            } else {
                crate::tables::LINEAR_DB_TABLE[i]
            };
            let b = w.to_le_bytes();
            t[2 * i] = b[0];
            t[2 * i + 1] = b[1];
            i += 1;
        }
        o = 256;
    }
    let mut i = 0;
    while i < 4 {
        t[o + i] = crate::tables::SHIFT_TABLE[i];
        i += 1;
    }
    i = 0;
    while i < 16 {
        t[o + 4 + i] = crate::tables::CHANNEL_ORDER[i];
        i += 1;
    }
    i = 0;
    while i < 19 {
        t[o + 20 + i] = crate::tables::ATTACK_TABLE[i];
        i += 1;
    }
    t
}

impl Variant {
    /// NitroSDK 2.x (2004-2005) driver: immediate start, no pan range, no clamps.
    pub const NITRO_2: Variant = Variant {
        prepared_start: false,
        pan_range: false,
        volume_clamp: false,
        tie_detaches: false,
        porta_releases: true,
        mute_command: false,
        release_disable: false,
        absolute_wave_offsets: false,
        inst_kind5: false,
        channel_lengths: false,
        db_zero: -723,
        linear_db_table: false,
        rodata_tail: tail(false),
    };

    /// NitroSDK 3.x and later, and TwlSDK: every switch on.
    pub const NITRO_4: Variant = Variant {
        prepared_start: true,
        pan_range: true,
        volume_clamp: true,
        tie_detaches: true,
        porta_releases: false,
        mute_command: true,
        release_disable: true,
        absolute_wave_offsets: true,
        inst_kind5: true,
        channel_lengths: false,
        db_zero: -32768,
        linear_db_table: true,
        rodata_tail: tail(true),
    };
}

impl Variant {
    /// Detect the driver build from an ARM7 module (the static module as stored in the ROM,
    /// autoload copies included). Returns `None` when no SND driver is linked.
    ///
    /// - The player-start routine stores the tempo accumulator right after the tempo
    ///   (`0x78`) and the tempo ratio (`0x100`): from a `mov rX, #0xF0` in the prepare/start
    ///   drivers ([`Variant::prepared_start`] and the switches that came with it), from a
    ///   zero register in the older ones.
    /// - The track interpreter's switch over commands `0xC0..` (a branch table, or the
    ///   halfword offset table of the TwlSDK compiler) gives the last command handled
    ///   (`0xD7`: [`Variant::mute_command`]) and the handlers of `0xC8` (two calls: release
    ///   and detach, [`Variant::tie_detaches`]) and `0xC9` (a call: [`Variant::porta_releases`]).
    ///
    /// The same two readings are made on Thumb builds of the driver (some ARM7 components carry
    /// the SND driver compiled to Thumb).
    ///
    /// Both readings are checked by the corpus gate, which renders every title with the
    /// variant detected here.
    pub fn detect(arm7: &[u8]) -> Option<Variant> {
        let n = arm7.len() / 4;
        let w = |i: usize| {
            u32::from_le_bytes([
                arm7[4 * i],
                arm7[4 * i + 1],
                arm7[4 * i + 2],
                arm7[4 * i + 3],
            ])
        };
        let (mut new, mut old) = (false, false);
        for i in 0..n {
            let x = w(i);
            if x & 0xFFFF_0FFF != 0xE3A0_0C01 {
                continue; // mov rA, #0x100
            }
            let ra = (x >> 12) & 15;
            for j in i + 1..(i + 4).min(n) {
                let y = w(j);
                if y & 0xFFF0_0FFF != 0xE1C0_01BA || (y >> 12) & 15 != ra {
                    continue; // strh rA, [rB, #0x1a]
                }
                let rb = (y >> 16) & 15;
                for k in j + 1..(j + 4).min(n) {
                    let z = w(k);
                    if z & 0xFFF0_0FFF == 0xE1C0_01BC && (z >> 16) & 15 == rb {
                        // strh rC, [rB, #0x1c]
                        let rc = (z >> 12) & 15;
                        let p = w(k - 1);
                        if p & 0xFFFF_0FFF == 0xE3A0_00F0 && (p >> 12) & 15 == rc {
                            new = true;
                        } else {
                            old = true;
                        }
                        break;
                    }
                }
                break;
            }
        }
        let thumb = !(new || old);
        if thumb {
            (new, old) = Self::thumb_generation(arm7);
        }
        let mut v = match (new, old) {
            (true, false) => Variant::NITRO_4,
            (false, true) => Variant::NITRO_2,
            _ => return None,
        };
        // the squared-volume table: [db0, -722, -721, -651, ...], then maybe the linear one
        for i in 0..arm7.len().saturating_sub(520) / 2 {
            let h = |k: usize| i16::from_le_bytes([arm7[2 * (i + k)], arm7[2 * (i + k) + 1]]);
            if h(1) == -722 && h(2) == -721 && h(3) == -651 && h(127) == 0 {
                v.db_zero = h(0);
                v.linear_db_table = h(128) == -32768 && h(129) == -421 && h(130) == -361;
                let start = 2 * i + 256;
                let end = (start + 512).min(arm7.len());
                v.rodata_tail = [0; 512];
                v.rodata_tail[..end - start].copy_from_slice(&arm7[start..end]);
                break;
            }
        }
        if !v.prepared_start && !thumb {
            for i in 0..n.saturating_sub(4) {
                if w(i) & 0xFFFF_0FFF != 0xE3A0_00F0 {
                    continue; // mov rX, #0xf0
                }
                let window = [w(i + 1), w(i + 2), w(i + 3)];
                let sub1 = window.iter().any(|&x| x & 0xFFF0_0FFF == 0xE240_0001);
                let mla = window
                    .iter()
                    .any(|&x| x & 0x0FE0_00F0 == 0x0020_0090 && x >> 28 == 0xE);
                if sub1 && mla {
                    v.channel_lengths = true;
                    break;
                }
            }
        }
        let switch = if thumb {
            Self::cx_switch_thumb(arm7).map(|(last, t)| (last, t, true))
        } else {
            Self::cx_switch(arm7).map(|(last, t)| (last, t, false))
        };
        if let Some((last, cases, thumb)) = switch {
            v.mute_command = last >= 0x17;
            let calls = |case: usize| {
                cases.get(case).map(|&t| {
                    if thumb {
                        Self::calls_in_case_thumb(arm7, t)
                    } else {
                        Self::calls_in_case(arm7, t)
                    }
                })
            };
            if let Some(c8) = calls(8) {
                v.tie_detaches = c8 >= 2;
            }
            if let Some(c9) = calls(9) {
                v.porta_releases = c9 >= 1;
            }
        }
        Some(v)
    }

    /// The `0xC0..` command switch: (highest case index, case targets as word indices).
    fn cx_switch(a: &[u8]) -> Option<(usize, alloc::vec::Vec<usize>)> {
        let n = a.len() / 4;
        let w = |i: usize| u32::from_le_bytes([a[4 * i], a[4 * i + 1], a[4 * i + 2], a[4 * i + 3]]);
        for i in 0..n.saturating_sub(6) {
            let x = w(i);
            if x & 0xFFF0_0FFF != 0xE240_00C0 {
                continue; // sub rA, rB, #0xc0
            }
            let ra = (x >> 12) & 15;
            let c = w(i + 1);
            if c & 0xFFFF_FF00 != (0xE350_0000 | ra << 16) {
                continue; // cmp rA, #imm
            }
            let last = (c & 0xFF) as usize;
            if w(i + 2) == 0x908F_F100 | ra {
                // addls pc, pc, rA, lsl #2 ; b default ; b case0 ...
                let mut t = alloc::vec::Vec::new();
                for k in 0..=last {
                    let j = i + 4 + k;
                    if j >= n || w(j) >> 24 != 0xEA {
                        return None;
                    }
                    let off = ((w(j) & 0x00FF_FFFF) << 8) as i32 >> 8;
                    t.push((j as i64 + 2 + off as i64) as usize);
                }
                return Some((last, t));
            }
            // TwlSDK: bhi ; add rA, pc, rA, lsl #1 ; ldrh rA, [rA, #4] ; add pc, pc, rA
            if w(i + 2) >> 24 == 0x8A
                && w(i + 3) == 0xE08F_0081 | ra << 12 | ra
                && w(i + 4) == 0xE1D0_00B4 | ra << 16 | ra << 12
                && w(i + 5) == 0xE08F_F000 | ra
            {
                let table = 4 * (i + 3) + 8 + 4;
                let mut t = alloc::vec::Vec::new();
                for k in 0..=last {
                    let o = table + 2 * k;
                    let h = u16::from_le_bytes([*a.get(o)?, *a.get(o + 1)?]) as usize;
                    t.push((4 * (i + 5) + 8 + h) / 4);
                }
                return Some((last, t));
            }
        }
        None
    }

    /// Thumb build of the driver (the same code compiled to Thumb): the player-start routine's
    /// `movs rT, #0x78; strh rT, [rB, #0x18]`, then `strh rA, [rB, #0x1a]` (tempo ratio) and
    /// `strh rC, [rB, #0x1c]` (tempo accumulator), with `movs rC, #0xF0` right before the
    /// last store in the prepare/start drivers. Returns (new, old) as the ARM reading does.
    fn thumb_generation(a: &[u8]) -> (bool, bool) {
        let n = a.len() / 2;
        let h = |i: usize| u16::from_le_bytes([a[2 * i], a[2 * i + 1]]);
        let (mut new, mut old) = (false, false);
        for i in 1..n {
            let x = h(i);
            let t = x & 7;
            // strh rT, [rB, #0x18] after movs rT, #0x78
            if x & 0xFFC0 != 0x8300 || h(i - 1) != 0x2078 | t << 8 {
                continue;
            }
            let rb = (x >> 3) & 7;
            let Some(j) = (i + 1..(i + 4).min(n)).find(|&j| h(j) & 0xFFF8 == 0x8340 | rb << 3)
            else {
                continue; // strh rA, [rB, #0x1a]
            };
            if let Some(k) = (j + 1..(j + 4).min(n)).find(|&k| h(k) & 0xFFF8 == 0x8380 | rb << 3) {
                // strh rC, [rB, #0x1c]
                let rc = h(k) & 7;
                if h(k - 1) == 0x20F0 | rc << 8 {
                    new = true;
                } else {
                    old = true;
                }
            }
        }
        (new, old)
    }

    /// The `0xC0..` command switch of a Thumb build: `subs rA, #0xc0; cmp rA, #last; bls;
    /// b default; adds rX, rA, rA; add rX, pc; ldrh rX, [rX, #k]; lsls; asrs`, then `add pc,
    /// rX` (newer builds) or `add rX, pc; bx rX` (older builds): signed halfword offsets from
    /// that last `add` + 4. Returns (highest case index, case targets as halfword indices).
    fn cx_switch_thumb(a: &[u8]) -> Option<(usize, alloc::vec::Vec<usize>)> {
        let n = a.len() / 2;
        let h = |i: usize| u16::from_le_bytes([a[2 * i], a[2 * i + 1]]);
        for i in 0..n.saturating_sub(12) {
            let x = h(i);
            if x & 0xF8FF != 0x38C0 {
                continue; // subs rA, #0xc0
            }
            let ra = (x >> 8) & 7;
            let c = h(i + 1);
            if c & 0xFF00 != 0x2800 | ra << 8 || h(i + 2) >> 8 != 0xD9 || h(i + 3) >> 11 != 0x1C {
                continue; // cmp rA, #last ; bls ; b default
            }
            let last = (c & 0xFF) as usize;
            let d = h(i + 4);
            let rx = d & 7;
            if d & 0xFE00 != 0x1800 || (d >> 3) & 7 != ra || (d >> 6) & 7 != ra {
                continue; // adds rX, rA, rA
            }
            if h(i + 5) != 0x4478 | rx || h(i + 6) & 0xF83F != 0x8800 | rx << 3 | rx {
                continue; // add rX, pc ; ldrh rX, [rX, #k]
            }
            let table = 2 * (i + 5) + 4 + 2 * ((h(i + 6) >> 6) & 31) as usize;
            if h(i + 7) != 0x0400 | rx << 3 | rx || h(i + 8) != 0x1400 | rx << 3 | rx {
                continue; // lsls rX, rX, #16 ; asrs rX, rX, #16
            }
            // add pc, rX  |  add rX, pc ; bx rX: offsets from that instruction + 4 either way
            let add_pc = h(i + 9) == 0x4487 | rx << 3;
            let add_bx = h(i + 9) == 0x4478 | rx && h(i + 10) == 0x4700 | rx << 3;
            if !(add_pc || add_bx) {
                continue;
            }
            let base = 2 * (i + 9) + 4;
            let mut t = alloc::vec::Vec::new();
            for k in 0..=last {
                let o = table + 2 * k;
                let off = i16::from_le_bytes([*a.get(o)?, *a.get(o + 1)?]) as i64;
                t.push(((base as i64 + off) as usize & !1) / 2);
            }
            return Some((last, t));
        }
        None
    }

    /// Thumb `BL` pairs in a case body up to its closing unconditional branch, `pop {.., pc}`
    /// or `bx`.
    fn calls_in_case_thumb(a: &[u8], start: usize) -> usize {
        let n = a.len() / 2;
        let h = |i: usize| u16::from_le_bytes([a[2 * i], a[2 * i + 1]]);
        let mut calls = 0;
        let mut j = start;
        while j < (start + 64).min(n) {
            let x = h(j);
            if x & 0xF800 == 0xF000 && j + 1 < n && h(j + 1) & 0xE800 == 0xE800 {
                calls += 1;
                j += 2;
                continue;
            }
            if x & 0xF800 == 0xE000 || x & 0xFF00 == 0xBD00 || x & 0xFF87 == 0x4700 {
                break;
            }
            j += 1;
        }
        calls
    }

    /// `BL` instructions in a case body up to its closing unconditional branch.
    fn calls_in_case(a: &[u8], start: usize) -> usize {
        let n = a.len() / 4;
        let mut calls = 0;
        for j in start..(start + 32).min(n) {
            let x = u32::from_le_bytes([a[4 * j], a[4 * j + 1], a[4 * j + 2], a[4 * j + 3]]);
            match x >> 24 {
                0xEB => calls += 1,
                0xEA => break,
                _ => {}
            }
            // pop {..., pc} / bx lr also end a body
            if x & 0xFFFF_8000 == 0xE8BD_8000 || x == 0xE12F_FF1E {
                break;
            }
        }
        calls
    }
}

impl Default for Variant {
    fn default() -> Self {
        Variant::NITRO_4
    }
}
