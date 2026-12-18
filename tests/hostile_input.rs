//! Hostile inputs: corrupted and random files must never panic (debug builds check arithmetic
//! overflow) and must end within the driver's own bounds. Synthetic data only.

use nitro_sequencer::{Error, Layout, Renderer, SequenceData, Variant};

/// xorshift64*: deterministic, no dependency.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

fn header(magic: &[u8; 4]) -> Vec<u8> {
    let mut h = magic.to_vec();
    h.extend_from_slice(&[0xFF, 0xFE, 0x00, 0x01, 0, 0, 0, 0, 0x10, 0, 1, 0]);
    h.extend_from_slice(b"DATA");
    h.extend_from_slice(&0u32.to_le_bytes());
    h
}

/// A sequence that opens tracks 0-3 and plays notes with LFO, sweep, portamento, variables,
/// calls and loops; a bank with one instrument of every kind; a wave archive with one wave.
fn seed_files() -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let mut seq = header(b"SSEQ");
    seq.extend_from_slice(&0x1Cu32.to_le_bytes());
    #[rustfmt::skip]
    let tracks: [(usize, &[u8]); 5] = [
        (0x00, &[
            0xFE, 0x0F, 0x00,                   // tracks 0-3
            0x93, 0x01, 0x40, 0x00, 0x00,       // open track 1
            0x93, 0x02, 0x60, 0x00, 0x00,       // open track 2
            0x93, 0x03, 0x80, 0x00, 0x00,       // open track 3
            0xC7, 0x01, 0xE1, 0xF0, 0x00,       // note wait on, tempo 240
            0x81, 0x00, 0xCA, 0x40, 0xCC, 0x01, // program 0, LFO depth 64, LFO to volume
            0xD4, 0x04, 0x3C, 0x7F, 0x06, 0x40, 0x60, 0x03, 0xFC, // loop 4 times: two notes
            0xB0, 0x00, 0x05, 0x00, 0xB3, 0x00, 0x03, 0x00, // variable 0 = 5, then *= 3
            0xB8, 0x00, 0x0F, 0x00, 0xA2, 0x3E, 0x7F, 0x04, // if variable 0 == 15: a note
            0xFF,
        ]),
        // PSG program, portamento from key 0x30 and a sweep, a note, a wait
        (0x40, &[0x81, 0x01, 0xC9, 0x30, 0xCF, 0x20, 0xE3, 0x00, 0x02, 0x48, 0x60, 0x10, 0x80, 0x10, 0xFF]),
        // noise program, call, a wait of random length
        (0x60, &[0x81, 0x02, 0x95, 0x70, 0x00, 0x00, 0xA0, 0x80, 0x01, 0x00, 0x08, 0x00, 0xFF]),
        (0x70, &[0x50, 0x7F, 0x08, 0xFD]),
        // key-split program, a tied note, mute with release
        (0x80, &[0xC8, 0x01, 0x81, 0x03, 0x30, 0x60, 0x08, 0x80, 0x08, 0xC8, 0x00, 0xD7, 0x03, 0xFF]),
    ];
    let data = seq.len();
    for (at, cmds) in tracks {
        seq.resize(data + at, 0);
        seq.extend_from_slice(cmds);
    }

    let mut bank = header(b"SBNK");
    bank.extend_from_slice(&[0u8; 32]);
    bank.extend_from_slice(&4u32.to_le_bytes());
    let recs = bank.len() as u32 + 16;
    for (i, kind) in [1u32, 2, 3, 0x11].into_iter().enumerate() {
        bank.extend_from_slice(&(kind | (recs + 10 * i as u32) << 8).to_le_bytes());
    }
    for _ in 0..3 {
        bank.extend_from_slice(&[0, 0, 0, 0, 60, 127, 100, 90, 110, 64]);
    }
    bank.extend_from_slice(&[40, 127, 0, 0, 0, 0, 0, 0]); // key split: two regions
    for kind in [1u16, 2] {
        bank.extend_from_slice(&kind.to_le_bytes());
        bank.extend_from_slice(&[0, 0, 0, 0, 60, 127, 100, 90, 110, 64]);
    }

    let mut swar = header(b"SWAR");
    swar.extend_from_slice(&[0u8; 32]);
    swar.extend_from_slice(&1u32.to_le_bytes());
    let off = swar.len() as u32 + 4;
    swar.extend_from_slice(&off.to_le_bytes());
    swar.extend_from_slice(&[0, 1]); // PCM8, loop
    swar.extend_from_slice(&16_384u16.to_le_bytes());
    swar.extend_from_slice(&1023u16.to_le_bytes());
    swar.extend_from_slice(&0u16.to_le_bytes());
    swar.extend_from_slice(&16u32.to_le_bytes());
    swar.extend((0..64).map(|i| if i % 16 < 8 { 0x40 } else { 0xC0 }));
    (seq, bank, swar)
}

fn play(seq: &[u8], bank: &[u8], swar: &[u8], variant: Variant, layout: Option<Layout>) {
    let data = SequenceData::sseq(seq, bank, [Some(swar), None, None, Some(swar)]);
    let r = match layout {
        Some(l) => Renderer::with_layout(&data, variant, l),
        None => Renderer::new(&data, variant),
    };
    let Ok(mut r) = r else {
        return;
    };
    let mut pcm = Vec::new();
    for _ in 0..48 {
        r.tick();
        pcm.clear();
        r.render_interval(&mut pcm);
        assert!(
            pcm.len() == 340 || pcm.len() == 342,
            "{} samples",
            pcm.len()
        );
        if r.is_finished() {
            break;
        }
    }
}

fn variants() -> [Variant; 3] {
    let mut oldest = Variant::NITRO_2;
    oldest.channel_lengths = true;
    [Variant::NITRO_2, Variant::NITRO_4, oldest]
}

#[test]
fn the_seed_plays_on_every_variant() {
    let (seq, bank, swar) = seed_files();
    for v in variants() {
        let data = SequenceData::sseq(&seq, &bank, [Some(&swar), None, None, None]);
        let mut r = Renderer::new(&data, v).unwrap();
        let mut started = 0u16;
        for _ in 0..2000 {
            r.tick();
            for (ch, c) in r.registers().chunks(16).take(16).enumerate() {
                started |= u16::from(c[3] >> 7) << ch;
            }
            if r.is_finished() {
                break;
            }
        }
        assert!(r.is_finished(), "the seed sequence ends");
        assert!(!r.driver().runaway);
        // PCM, PSG (channels 8-13) and noise (14-15) notes all started
        assert!(started & 0x00FF != 0 && started & 0x3F00 != 0 && started & 0xC000 != 0);
    }
}

#[test]
fn corrupted_files_never_panic() {
    let (seq, bank, swar) = seed_files();
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for round in 0..600 {
        let (mut s, mut b, mut w) = (seq.clone(), bank.clone(), swar.clone());
        for _ in 0..1 + rng.below(4) {
            let f = match rng.below(4) {
                0 | 1 => &mut s,
                2 => &mut b,
                _ => &mut w,
            };
            // keep the magic so the corruption reaches the driver
            let at = 4 + rng.below(f.len() - 4);
            f[at] = match rng.below(4) {
                0 => 0xFF,
                1 => 0x80,
                2 => 0,
                _ => rng.next() as u8,
            };
        }
        if round % 7 == 0 {
            let cut = 4 + rng.below(s.len() - 4);
            s.truncate(cut);
        }
        if round % 11 == 0 {
            let cut = 4 + rng.below(b.len() - 4);
            b.truncate(cut);
        }
        play(&s, &b, &w, variants()[round % 3], None);
    }
}

#[test]
fn random_sequences_never_panic() {
    let (_, bank, swar) = seed_files();
    let mut rng = Rng(0x0123_4567_89AB_CDEF);
    for round in 0..300 {
        let mut s = header(b"SSEQ");
        s.extend_from_slice(&0x1Cu32.to_le_bytes());
        let n = 8 + rng.below(120);
        s.extend((0..n).map(|_| rng.next() as u8));
        play(&s, &bank, &swar, variants()[round % 3], None);
    }
}

#[test]
fn any_layout_is_safe() {
    let (seq, bank, swar) = seed_files();
    for base in [
        0u32,
        0x01FF_FFF0,
        0x0200_0000,
        0x07FF_FF00,
        0xFFFF_EFF0,
        0xFFFF_FF00,
        0xFFFF_FFFF,
    ] {
        let layout = Layout {
            seq: base,
            bank: base.wrapping_add(0x1000),
            wave_archives: [base.wrapping_add(0x2000), 0, 0, base.wrapping_sub(0x40)],
        };
        play(&seq, &bank, &swar, Variant::NITRO_4, Some(layout));
    }
}

/// Addresses the driver computes from file contents wrap in its 32-bit address space.
#[test]
fn addresses_from_files_wrap() {
    let (_, _, swar) = seed_files();
    let mut seq = header(b"SSEQ");
    seq.extend_from_slice(&0x1Cu32.to_le_bytes());
    // programs 0-4, one note each
    for program in 0..5u8 {
        seq.extend_from_slice(&[0x81, program, 0x3C, 0x7F, 0x02, 0x80, 0x02]);
    }
    seq.push(0xFF);
    let mut bank = header(b"SBNK");
    bank.extend_from_slice(&[0u8; 32]);
    bank.extend_from_slice(&5u32.to_le_bytes());
    let recs = bank.len() as u32 + 20;
    // a direct wave address at the top of the address space, a wave of an absent slot, a
    // wave index past the archive, and a drum set and a key split whose records lie far
    // outside the file
    bank.extend_from_slice(&(4 | recs << 8).to_le_bytes());
    bank.extend_from_slice(&(1 | (recs + 10) << 8).to_le_bytes());
    bank.extend_from_slice(&(1 | (recs + 20) << 8).to_le_bytes());
    bank.extend_from_slice(&0xFFFF_FF10u32.to_le_bytes());
    bank.extend_from_slice(&0xFFFF_FF11u32.to_le_bytes());
    bank.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF, 60, 127, 100, 90, 110, 64]);
    bank.extend_from_slice(&[0, 0, 0xFF, 0xFF, 60, 127, 100, 90, 110, 64]);
    bank.extend_from_slice(&[0xFF, 0xFF, 0, 0, 60, 127, 100, 90, 110, 64]);
    for v in variants() {
        for base in [0x0800_0000u32, 0xFF00_0000, 0xFFFF_F000] {
            let layout = Layout {
                seq: base,
                bank: base.wrapping_add(0x800),
                wave_archives: [0xFFFF_FFC0, 0, 0, 0xFFFF_FFF8],
            };
            play(&seq, &bank, &swar, v, Some(layout));
        }
    }
}

#[test]
fn wrong_files_are_refused() {
    let (seq, bank, swar) = seed_files();
    let no = [None; 4];
    let new = |s: &[u8], b: &[u8], w: [Option<&[u8]>; 4]| {
        Renderer::new(&SequenceData::sseq(s, b, w), Variant::NITRO_4).map(|_| ())
    };
    assert_eq!(new(&bank, &bank, no), Err(Error::NotSequence));
    assert_eq!(new(&seq, &seq, no), Err(Error::NotBank));
    assert_eq!(new(&seq[..3], &bank, no), Err(Error::Truncated));
    assert_eq!(new(&seq[..0x10], &bank, no), Err(Error::Truncated));
    assert_eq!(new(&seq, &bank[..0x20], no), Err(Error::Truncated));
    assert_eq!(
        new(&seq, &bank, [None, Some(&bank[..]), None, None]),
        Err(Error::NotWaveArchive(1))
    );
    assert_eq!(
        new(&seq, &bank, [Some(&swar[..]), None, None, None]),
        Ok(())
    );
    assert_eq!(
        SequenceData::ssar(&seq, 0, &bank, no).map(|_| ()),
        Err(Error::NotSequence)
    );
    let mut ssar = header(b"SSAR");
    ssar.extend_from_slice(&0x20u32.to_le_bytes());
    ssar.extend_from_slice(&1u32.to_le_bytes());
    assert_eq!(
        SequenceData::ssar(&ssar, 1, &bank, no).map(|_| ()),
        Err(Error::NoSuchRecord(1))
    );
    assert_eq!(
        SequenceData::ssar(&ssar, 0, &bank, no).map(|_| ()),
        Err(Error::Truncated)
    );
    ssar.extend_from_slice(&[0x34, 0x12, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    assert_eq!(
        SequenceData::ssar(&ssar, 0, &bank, no).unwrap().offset,
        0x1234
    );
}

#[test]
fn detect_never_panics() {
    let mut rng = Rng(0xDEAD_BEEF_CAFE_F00D);
    // ARM and Thumb fragments detection keys on, so random images reach every reader
    let arm: [u32; 8] = [
        0xE3A0_0C01,
        0xE1C5_01BA,
        0xE3A0_00F0,
        0xE1C5_01BC,
        0xE240_00C0,
        0xE350_0017,
        0x908F_F100,
        0xEAFF_FFFF,
    ];
    let thumb: [u16; 11] = [
        0x2078, 0x8320, 0x8360, 0x20F0, 0x83A0, 0x38C0, 0x2816, 0xD900, 0xE7FE, 0x1800, 0x4478,
    ];
    for len in 0..40usize {
        let img: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
        let _ = Variant::detect(&img);
    }
    for _ in 0..400 {
        let len = rng.below(3000);
        let mut img: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
        for _ in 0..rng.below(24) {
            if rng.below(2) == 0 {
                let w = arm[rng.below(arm.len())] | (rng.below(16) as u32) << 12;
                if let Some(d) = (len >= 4).then(|| rng.below(len / 4) * 4) {
                    img[d..d + 4].copy_from_slice(&w.to_le_bytes());
                }
            } else {
                let h = thumb[rng.below(thumb.len())];
                if let Some(d) = (len >= 2).then(|| rng.below(len / 2) * 2) {
                    img[d..d + 2].copy_from_slice(&h.to_le_bytes());
                }
            }
        }
        // the squared-volume table's first words, so the table reader runs to the image end
        if len > 16 && rng.below(3) == 0 {
            let d = rng.below((len - 8) / 2) * 2;
            for (k, v) in [-723i16, -722, -721, -651].into_iter().enumerate() {
                img[d + 2 * k..d + 2 * k + 2].copy_from_slice(&v.to_le_bytes());
            }
        }
        let _ = Variant::detect(&img);
    }
}
