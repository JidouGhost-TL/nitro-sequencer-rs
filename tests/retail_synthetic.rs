//! A synthetic sequence that walks the command set, checked against the retail drivers.
//!
//! The sequence, bank and wave archive below are our own data (no retail file). The goldens
//! are the SHA-256 of the per-tick sound-register states that retail ARM7 SND drivers
//! produced for exactly these files, run in an emulator by the ds-research harness with the
//! canonical drive [`Renderer`] documents (2026-12-18): 37 retail driver builds, one per
//! driver version cluster of the corpus (NitroSDK 2.0 to TwlSDK 5.5, ARM and Thumb builds).
//! Builds with the same switches gave the same states; each row of [`GOLDENS`] is one set of
//! switches `Variant::detect` reported, with the number of builds behind it.
//!
//! Unlike `tests/corpus.rs` this needs no external corpus, so the byte-exact comparison with
//! the retail drivers runs on every `cargo test`. It covers what the tracks below play: six
//! tracks, PCM8 / PCM16 / ADPCM / PSG / noise notes, drum-set and key-split instruments, the
//! LFO on volume, pan and pitch with a delay, sweep and portamento, tie, mute, call / return,
//! loop, every variable command and comparison, the `if`, random and variable prefixes,
//! envelope overrides, and a one-shot wave ending through the busy flag.

use nitro_sequencer::{Renderer, SequenceData, Variant};
use sha2::{Digest, Sha256};

/// Driver ticks the harness ran at most (the sequence ends before).
const TICK_CAP: u32 = 3000;

/// (offset in the sequence data, commands) per track.
#[rustfmt::skip]
const TRACKS: &[(usize, &[u8])] = &[
    (0x000, &[
        0xFE, 0x3F, 0x00, // open tracks 0-5
        0x93, 0x01, 0x00, 0x01, 0x00, // track 1
        0x93, 0x02, 0x20, 0x01, 0x00, // track 2
        0x93, 0x03, 0x40, 0x01, 0x00, // track 3
        0x93, 0x04, 0x70, 0x01, 0x00, // track 4
        0x93, 0x05, 0xA0, 0x01, 0x00, // track 5
        0xE1, 0xC8, 0x00, // tempo 200
        0xC2, 0x70, // player volume 112
        0xC7, 0x01, // note wait on
        0x81, 0x00, // program 0
        0xC1, 0x64, // volume 100
        0xD5, 0x78, // expression 120
        0xC0, 0x20, // pan 32
        0xCA, 0x30, // LFO depth 48
        0xCB, 0x20, // LFO speed 32
        0xCD, 0x02, // LFO range 2
        0xCC, 0x01, // LFO to volume
        0xE0, 0x04, 0x00, // LFO delay 4
        0xD4, 0x03, // loop 3 times
        0x3C, 0x7F, 0x0C, // note
        0x40, 0x50, 0x0C, // note
        0xFC, // loop end
        0xCC, 0x02, // LFO to pan
        0x43, 0x60, 0x18, // note
        0xCC, 0x00, // LFO to pitch
        0xC4, 0x20, // pitch bend 32
        0xC5, 0x0C, // bend range 12
        0x45, 0x70, 0x18, // note
        0xB0, 0x00, 0x05, 0x00, // var 0 = 5
        0xB1, 0x00, 0x03, 0x00, // var 0 += 3
        0xB2, 0x00, 0x01, 0x00, // var 0 -= 1
        0xB3, 0x00, 0x06, 0x00, // var 0 *= 6
        0xB4, 0x00, 0x05, 0x00, // var 0 /= 5
        0xB5, 0x00, 0x02, 0x00, // var 0 <<= 2
        0xB5, 0x00, 0xFF, 0xFF, // var 0 >>= 1
        0xB6, 0x01, 0x07, 0x00, // var 1 = random 0..7
        0xB8, 0x00, 0x10, 0x00, // var 0 == 16 (true)
        0xA2, 0xD5, 0x60, // if: expression 96
        0xBD, 0x00, 0x10, 0x00, // var 0 != 16 (false)
        0xA2, 0xD5, 0x10, // if: expression 16
        0xB9, 0x00, 0x10, 0x00, // var 0 >= 16 (true)
        0xA2, 0xC1, 0x78, // if: volume 120
        0xBA, 0x00, 0x10, 0x00, // var 0 > 16 (false)
        0xA2, 0xC1, 0x10, // if: volume 16
        0xBB, 0x00, 0x10, 0x00, // var 0 <= 16 (true)
        0xA2, 0xC3, 0x02, // if: transpose 2
        0xBC, 0x00, 0x10, 0x00, // var 0 < 16 (false)
        0xA2, 0xC3, 0x0C, // if: transpose 12
        0xA1, 0x3C, 0x60, 0x00, // note, length var 0
        0xA0, 0xC0, 0x20, 0x00, 0x60, 0x00, // pan random 32..96
        0x3E, 0x7F, 0x10, // note
        0xC7, 0x00, // note wait off
        0x41, 0x60, 0x08, // note
        0xA0, 0x80, 0x02, 0x00, 0x0A, 0x00, // wait random 2..10
        0xA1, 0x80, 0x01, // wait var 1
        0xC7, 0x01, // note wait on
        0xD0, 0x7E, // attack 126
        0xD1, 0x50, // decay 80
        0xD2, 0x40, // sustain 64
        0xD3, 0x60, // release 96
        0x3C, 0x7F, 0x20, // note
        0xFF, // end
    ]),
    (0x100, &[
        0x81, 0x01, // program 1
        0xC6, 0x50, // priority 80
        0xC9, 0x30, // portamento from key 48
        0xCF, 0x18, // portamento time 24
        0x48, 0x60, 0x10, // note
        0x80, 0x18, // wait 24
        0xCE, 0x00, // portamento off
        0xCF, 0x00, // portamento time 0
        0xE3, 0x00, 0x03, // sweep pitch 768
        0x4C, 0x60, 0x10, // note
        0x80, 0x20, // wait 32
        0xFF, // end
    ]),
    (0x120, &[
        0x81, 0x02, // program 2
        0x95, 0x30, 0x01, 0x00, // call
        0x80, 0x08, // wait 8
        0x95, 0x30, 0x01, 0x00, // call
        0x80, 0x10, // wait 16
        0xFF, // end
    ]),
    (0x130, &[
        0x50, 0x7F, 0x06, // note
        0x80, 0x08, // wait 8
        0xFD, // return
    ]),
    (0x140, &[
        0x81, 0x03, // program 3
        0xC8, 0x01, // tie on
        0x30, 0x60, 0x08, // note
        0x80, 0x08, // wait 8
        0x34, 0x60, 0x08, // note (tied)
        0x80, 0x08, // wait 8
        0xC8, 0x00, // tie off
        0x80, 0x04, // wait 4
        0xD7, 0x02, // mute with release
        0x3C, 0x50, 0x08, // note (muted)
        0x80, 0x04, // wait 4
        0xD7, 0x00, // mute off
        0x18, 0x50, 0x08, // note
        0x80, 0x10, // wait 16
        0xFF, // end
    ]),
    (0x170, &[
        0x81, 0x04, // program 4
        0xC7, 0x01, // note wait on
        0x3C, 0x7F, 0x30, // note
        0x3D, 0x7F, 0x30, // note
        0xFF, // end
    ]),
    (0x1A0, &[
        0x81, 0x00, // program 0
        0xE3, 0x80, 0xFE, // sweep pitch -384
        0x3C, 0x7F, 0x30, // note
        0x80, 0x30, // wait 48
        0xE3, 0x00, 0x00, // sweep pitch 0
        0xCA, 0x7F, // LFO depth 127
        0xCD, 0x10, // LFO range 16
        0xCB, 0x7F, // LFO speed 127
        0x3C, 0x7F, 0x30, // note
        0x80, 0x40, // wait 64
        0xFF, // end
    ]),
];

fn header(magic: &[u8; 4]) -> Vec<u8> {
    let mut h = magic.to_vec();
    h.extend_from_slice(&[0xFF, 0xFE, 0x00, 0x01, 0, 0, 0, 0, 0x10, 0, 1, 0]);
    h.extend_from_slice(b"DATA");
    h.extend_from_slice(&0u32.to_le_bytes());
    h
}

/// An instrument record: wave or duty, wave-archive slot, original key, attack, decay,
/// sustain, release, pan.
fn inst(a: u16, b: u16, key: u8, adsr: [u8; 4], pan: u8) -> Vec<u8> {
    let mut r = a.to_le_bytes().to_vec();
    r.extend_from_slice(&b.to_le_bytes());
    r.push(key);
    r.extend_from_slice(&adsr);
    r.push(pan);
    r
}

/// A wave: format, loop flag, rate, timer, loop start and loop length (words), data.
fn wave(format: u8, looped: u8, loop_start: u16, loop_len: u32, data: Vec<u8>) -> Vec<u8> {
    let mut w = vec![format, looped];
    w.extend_from_slice(&16_384u16.to_le_bytes());
    w.extend_from_slice(&1023u16.to_le_bytes());
    w.extend_from_slice(&loop_start.to_le_bytes());
    w.extend_from_slice(&loop_len.to_le_bytes());
    w.extend(data);
    w
}

fn files() -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let mut seq = header(b"SSEQ");
    seq.extend_from_slice(&0x1Cu32.to_le_bytes());
    let data = seq.len();
    for (at, cmds) in TRACKS {
        assert!(
            seq.len() <= data + at,
            "track at {at:#x} overlaps the one before"
        );
        seq.resize(data + at, 0);
        seq.extend_from_slice(cmds);
    }

    // programs: 0 PCM (wave 0), 1 PSG (duty 2), 2 noise, 3 key split (PCM16 up to key 47, PSG
    // above), 4 drum set for keys 60-61 (one-shot PCM16, looped ADPCM)
    let mut split = vec![47, 127, 0, 0, 0, 0, 0, 0];
    split.extend_from_slice(&1u16.to_le_bytes());
    split.extend(inst(1, 0, 48, [127, 110, 100, 100], 80));
    split.extend_from_slice(&2u16.to_le_bytes());
    split.extend(inst(5, 0, 60, [110, 100, 80, 100], 50));
    let mut drums = vec![60, 61];
    drums.extend_from_slice(&1u16.to_le_bytes());
    drums.extend(inst(1, 0, 60, [127, 127, 127, 127], 64));
    drums.extend_from_slice(&1u16.to_le_bytes());
    drums.extend(inst(2, 0, 61, [127, 127, 127, 100], 64));
    let records: [(u32, Vec<u8>); 5] = [
        (1, inst(0, 0, 60, [127, 100, 90, 110], 64)),
        (2, inst(2, 0, 60, [120, 90, 100, 105], 30)),
        (3, inst(0, 0, 60, [127, 127, 127, 120], 100)),
        (0x11, split),
        (0x10, drums),
    ];
    let mut bank = header(b"SBNK");
    bank.extend_from_slice(&[0u8; 32]); // wave-archive links, filled by the loader
    bank.extend_from_slice(&(records.len() as u32).to_le_bytes());
    let mut off = (bank.len() + 4 * records.len()) as u32;
    for (kind, r) in &records {
        bank.extend_from_slice(&(kind | off << 8).to_le_bytes());
        off += r.len() as u32;
    }
    for (_, r) in &records {
        bank.extend_from_slice(r);
    }

    let waves = [
        // PCM8 square, looped
        wave(
            0,
            1,
            0,
            16,
            (0..64)
                .map(|i| if i % 16 < 8 { 0x40 } else { 0xC0 })
                .collect(),
        ),
        // PCM16, one-shot
        wave(
            1,
            0,
            0,
            64,
            (0..128i32)
                .flat_map(|i| ((((i * 37) % 200 - 100) * 256) as i16).to_le_bytes())
                .collect(),
        ),
        // IMA-ADPCM (header: predictor 0, step index 20), looped
        wave(
            2,
            1,
            1,
            15,
            [0, 0, 20, 0]
                .into_iter()
                .chain((0..60u32).map(|i| (i * 7 + 3) as u8))
                .collect(),
        ),
    ];
    let mut swar = header(b"SWAR");
    swar.extend_from_slice(&[0u8; 32]);
    swar.extend_from_slice(&(waves.len() as u32).to_le_bytes());
    let mut off = (swar.len() + 4 * waves.len()) as u32;
    for w in &waves {
        swar.extend_from_slice(&off.to_le_bytes());
        off += w.len() as u32;
    }
    for w in &waves {
        swar.extend_from_slice(w);
    }
    (seq, bank, swar)
}

/// The switches of one group of retail builds and what those builds produced.
struct Golden {
    /// Retail builds (of the 37 run) with these switches.
    builds: u32,
    /// The prepare/start generation: `prepared_start` and the switches that came with it
    /// (`pan_range`, `volume_clamp`, `release_disable`, `absolute_wave_offsets`, `inst_kind5`).
    new: bool,
    db_zero: i16,
    linear_db_table: bool,
    mute_command: bool,
    tie_detaches: bool,
    porta_releases: bool,
    channel_lengths: bool,
    ticks: u32,
    state_sha256: &'static str,
}

const NEW: &str = "1bee23f9b14ad66198e65b974e5f566a444bc39175d30f9eeebcda24cac0ff62";
const NEW_NO_MUTE: &str = "2c65b02d046910da5cbfda91247fea64b5f841043839d9a5b082c00b39862656";
const OLD: &str = "a10640320e3fbe8a1ce0027fb0f806c209dccd281e8d0234340fc72cbcc2b43d";
const OLDEST: &str = "711066b78214d6d4b9914172a15ae411bd5a23b019f0af3d3906ad8d0c8c0f4f";

#[rustfmt::skip]
const GOLDENS: &[Golden] = &[
    Golden { builds: 6, new: true, db_zero: -32768, linear_db_table: true, mute_command: true, tie_detaches: true, porta_releases: false, channel_lengths: false, ticks: 525, state_sha256: NEW },
    Golden { builds: 15, new: true, db_zero: -32768, linear_db_table: false, mute_command: true, tie_detaches: true, porta_releases: false, channel_lengths: false, ticks: 525, state_sha256: NEW },
    Golden { builds: 5, new: true, db_zero: -723, linear_db_table: false, mute_command: false, tie_detaches: true, porta_releases: false, channel_lengths: false, ticks: 525, state_sha256: NEW_NO_MUTE },
    Golden { builds: 2, new: true, db_zero: -32768, linear_db_table: false, mute_command: false, tie_detaches: true, porta_releases: false, channel_lengths: false, ticks: 525, state_sha256: NEW_NO_MUTE },
    Golden { builds: 2, new: false, db_zero: -723, linear_db_table: false, mute_command: false, tie_detaches: false, porta_releases: true, channel_lengths: false, ticks: 533, state_sha256: OLD },
    Golden { builds: 3, new: false, db_zero: -723, linear_db_table: false, mute_command: false, tie_detaches: true, porta_releases: false, channel_lengths: false, ticks: 533, state_sha256: OLD },
    Golden { builds: 3, new: false, db_zero: -723, linear_db_table: false, mute_command: false, tie_detaches: true, porta_releases: true, channel_lengths: false, ticks: 533, state_sha256: OLD },
    Golden { builds: 1, new: false, db_zero: -723, linear_db_table: false, mute_command: false, tie_detaches: false, porta_releases: true, channel_lengths: true, ticks: 533, state_sha256: OLDEST },
];

impl Golden {
    /// The variant with the common read-only data layout (the sequence keeps volume and
    /// attack bytes in range, so the build-specific bytes after the tables are not read).
    fn variant(&self) -> Variant {
        // the constant whose read-only data layout matches `linear_db_table`
        let mut v = if self.linear_db_table {
            Variant::NITRO_4
        } else {
            Variant::NITRO_2
        };
        v.prepared_start = self.new;
        v.pan_range = self.new;
        v.volume_clamp = self.new;
        v.release_disable = self.new;
        v.absolute_wave_offsets = self.new;
        v.inst_kind5 = self.new;
        v.db_zero = self.db_zero;
        v.linear_db_table = self.linear_db_table;
        v.mute_command = self.mute_command;
        v.tie_detaches = self.tie_detaches;
        v.porta_releases = self.porta_releases;
        v.channel_lengths = self.channel_lengths;
        v
    }
}

fn render(seq: &[u8], bank: &[u8], swar: &[u8], variant: Variant) -> (u32, String) {
    let data = SequenceData::sseq(seq, bank, [Some(swar), None, None, None]);
    let mut r = Renderer::new(&data, variant).unwrap();
    let mut h = Sha256::new();
    let mut n = 0;
    for _ in 0..TICK_CAP {
        r.tick();
        h.update(r.registers());
        n += 1;
        if r.is_finished() {
            break;
        }
    }
    let hex = h.finalize().iter().map(|x| format!("{x:02x}")).collect();
    (n, hex)
}

#[test]
fn synthetic_sequence_matches_retail_drivers() {
    let (seq, bank, swar) = files();
    assert_eq!(GOLDENS.iter().map(|g| g.builds).sum::<u32>(), 37);
    for (i, g) in GOLDENS.iter().enumerate() {
        let (ticks, hash) = render(&seq, &bank, &swar, g.variant());
        assert_eq!(ticks, g.ticks, "row {i}: tick count");
        assert_eq!(hash, g.state_sha256, "row {i}: register states");
    }
}

/// Rendering audio between the ticks (instead of only advancing time) leaves the register
/// states unchanged, and the audio is not silent.
#[test]
fn rendering_does_not_change_the_states() {
    let (seq, bank, swar) = files();
    let g = &GOLDENS[0];
    let data = SequenceData::sseq(&seq, &bank, [Some(&swar), None, None, None]);
    let mut r = Renderer::new(&data, g.variant()).unwrap();
    let mut h = Sha256::new();
    let mut pcm = Vec::new();
    while !r.is_finished() && r.ticks() < u64::from(TICK_CAP) {
        r.tick();
        h.update(r.registers());
        r.render_interval(&mut pcm);
    }
    let hex: String = h.finalize().iter().map(|x| format!("{x:02x}")).collect();
    assert_eq!(hex, g.state_sha256);
    assert_eq!(r.ticks(), u64::from(g.ticks));
    let frames = pcm.len() as u64 / 2;
    assert!((170 * r.ticks()..=171 * r.ticks()).contains(&frames));
    assert!(pcm.chunks(2).any(|f| f[0] != 0) && pcm.chunks(2).any(|f| f[1] != 0));
}
