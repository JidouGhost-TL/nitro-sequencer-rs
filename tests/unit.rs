//! Unit tests on synthetic inputs (the real-data gate is `tests/corpus.rs`).

use nitro_sequencer::engine::{calc_channel_volume, calc_timer};
use nitro_sequencer::tables::{
    DECIBEL_SQUARE_TABLE, LINEAR_DB_TABLE, PITCH_TABLE, SINE_TABLE, VOLUME_TABLE,
};
use nitro_sequencer::{Driver, Renderer, SequenceData, Variant};

#[test]
fn tables_follow_their_formulas() {
    for (i, &v) in PITCH_TABLE.iter().enumerate() {
        let f = (65536.0 * (2f64.powf(i as f64 / 768.0) - 1.0)).round() as u16;
        assert_eq!(v, f, "pitch {i}");
    }
    for (i, &v) in DECIBEL_SQUARE_TABLE.iter().enumerate().skip(2) {
        let f = (400.0 * (i as f64 / 127.0).log10()).round() as i16;
        assert_eq!(v, f, "decibel {i}");
    }
    for (i, &v) in SINE_TABLE.iter().enumerate() {
        let f = (127.0 * (i as f64 * std::f64::consts::PI / 64.0).sin()).round() as i8;
        assert_eq!(v, f, "sine {i}");
    }
    for (i, &v) in LINEAR_DB_TABLE.iter().enumerate().skip(1) {
        let f = (200.0 * (i as f64 / 127.0).log10()).round() as i16;
        assert_eq!(v, f, "linear decibel {i}");
    }
    assert_eq!(LINEAR_DB_TABLE[0], -32768);
    assert_eq!(VOLUME_TABLE[723], 127);
    assert_eq!(VOLUME_TABLE[0], 0);
    // the volume table is data; it stays within 1 of the rounded curve of its four
    // data-shift ranges
    for (i, &v) in VOLUME_TABLE.iter().enumerate() {
        let db = i as i32 - 723;
        let divider = match db {
            ..=-241 => 16.0,
            -240..=-121 => 4.0,
            -120..=-61 => 2.0,
            _ => 1.0,
        };
        let f = 128.0 * 10f64.powf(f64::from(db) / 200.0) * divider;
        assert!(
            (f64::from(v) - f.round()).abs() <= 1.0,
            "volume {i}: {v} vs {f}"
        );
        assert_eq!(calc_channel_volume(db) & 0xFF, u16::from(v));
    }
}

#[test]
fn timer_scales_by_octaves() {
    assert_eq!(calc_timer(1000, 0), 1000);
    assert_eq!(calc_timer(1000, 768), 500);
    assert_eq!(calc_timer(1000, -768), 2000);
    assert_eq!(calc_timer(1000, 64), 943); // one semitone up
    assert_eq!(calc_timer(0, 0), 0x10);
    assert_eq!(calc_timer(0xFFFF, -768 * 3), 0xFFFF);
}

#[test]
fn channel_volume_picks_the_data_shift() {
    assert_eq!(calc_channel_volume(0), 127);
    assert_eq!(calc_channel_volume(5), 127);
    assert_eq!(calc_channel_volume(-60) >> 8, 0);
    assert_eq!(calc_channel_volume(-61) >> 8, 1);
    assert_eq!(calc_channel_volume(-121) >> 8, 2);
    assert_eq!(calc_channel_volume(-241) >> 8, 3);
    assert_eq!(calc_channel_volume(-10_000), 3 << 8);
}

#[test]
fn random_is_the_driver_lcg() {
    let mut d = Driver::new(Variant::NITRO_4);
    let a = d.calc_random();
    let s = 0x1234_5678u32
        .wrapping_mul(0x0019_660D)
        .wrapping_add(0x3C6E_F35F);
    assert_eq!(a, (s >> 16) as u16);
}

#[test]
fn detects_both_generations() {
    // mov r0,#0x100; strh r0,[r5,#0x1a]; mov r0,#0xf0; strh r0,[r5,#0x1c]
    let new = [0xE3A0_0C01u32, 0xE1C5_01BA, 0xE3A0_00F0, 0xE1C5_01BC];
    // mov r1,#0x100; strh r1,[r0,#0x1a]; strh r3,[r0,#0x1c]
    let old = [0xE3A0_1C01u32, 0xE1C0_11BA, 0xE1C0_31BC, 0xE1A0_0000];
    let bytes = |w: &[u32]| w.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
    assert_eq!(Variant::detect(&bytes(&new)), Some(Variant::NITRO_4));
    assert_eq!(Variant::detect(&bytes(&old)), Some(Variant::NITRO_2));
    assert_eq!(Variant::detect(&[0u8; 64]), None);
}

#[test]
fn detects_thumb_builds() {
    let bytes = |h: &[u16]| h.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
    // movs r0,#0x78; strh r0,[r4,#0x18]; adds r0,#0x88; strh r0,[r4,#0x1a]; movs r0,#0xf0;
    // strh r0,[r4,#0x1c]
    let new = [0x2078u16, 0x8320, 0x3088, 0x8360, 0x20F0, 0x83A0];
    // movs r1,#0x78; strh r1,[r0,#0x18]; ldr r1,[pc,#..]; strh r1,[r0,#0x1a]; strh r2,[r0,#0x1c]
    let old = [0x2178u16, 0x8301, 0x4913, 0x8341, 0x8382, 0x46C0];
    let v = Variant::detect(&bytes(&new)).expect("thumb prepare/start build");
    assert!(v.prepared_start && v.mute_command);
    let v = Variant::detect(&bytes(&old)).expect("thumb immediate-start build");
    assert!(!v.prepared_start);
    // the 0xC0 switch: subs r6,#0xc0; cmp r6,#0x16; bls; b default; adds r0,r6,r6; add r0,pc;
    // ldrh r0,[r0,#8]; lsls r0,r0,#16; asrs r0,r0,#16; add r0,pc; bx r0; then the offsets
    let mut code = new.to_vec();
    let sw = code.len();
    code.extend_from_slice(&[
        0x3EC0, 0x2E16, 0xD900, 0xE7FE, 0x19B0, 0x4478, 0x8900, 0x0400, 0x1400, 0x4478, 0x4700,
    ]);
    let table = code.len();
    let base = 2 * (sw + 9) + 4; // the second add + 4
    let body = table + 23; // case bodies after the 23 offsets
    for k in 0..23 {
        code.push((2 * (body + 5 * k) - base + 1) as u16);
    }
    for k in 0..23 {
        // case 8 (0xC8): two calls; case 9 (0xC9): none; others one
        let calls: &[u16] = match k {
            8 => &[0xF000, 0xF800, 0xF000, 0xF800],
            9 => &[0x46C0, 0x46C0, 0x46C0, 0x46C0],
            _ => &[0xF000, 0xF800, 0x46C0, 0x46C0],
        };
        code.extend_from_slice(calls);
        code.push(0xE7FE); // b (the case's closing branch)
    }
    let v = Variant::detect(&bytes(&code)).expect("thumb build with switch");
    assert!(!v.mute_command, "switch ends at 0xD6");
    assert!(v.tie_detaches);
    assert!(!v.porta_releases);
}

fn header(magic: &[u8; 4], size: usize, blocks: u16) -> Vec<u8> {
    let mut h = magic.to_vec();
    h.extend_from_slice(&0xFEFFu16.to_le_bytes());
    h.extend_from_slice(&0x0100u16.to_le_bytes());
    h.extend_from_slice(&(size as u32).to_le_bytes());
    h.extend_from_slice(&0x10u16.to_le_bytes());
    h.extend_from_slice(&blocks.to_le_bytes());
    h
}

/// One SSEQ (note 60 for 48 ticks, then end), one SBNK (program 0: PCM, wave 0 of slot 0,
/// key 60, instant attack, full sustain, release 127), one SWAR (a PCM8 square wave, looped).
fn synthetic() -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let cmds = [0x3C, 0x7F, 0x30, 0xFF];
    let mut seq = header(b"SSEQ", 0x1C + cmds.len(), 1);
    seq.extend_from_slice(b"DATA");
    seq.extend_from_slice(&((8 + 4 + cmds.len()) as u32).to_le_bytes());
    seq.extend_from_slice(&0x1Cu32.to_le_bytes());
    seq.extend_from_slice(&cmds);

    let mut bank = header(b"SBNK", 0, 1);
    bank.extend_from_slice(b"DATA");
    bank.extend_from_slice(&0u32.to_le_bytes());
    bank.extend_from_slice(&[0u8; 32]); // wave archive links, filled by the renderer
    bank.extend_from_slice(&1u32.to_le_bytes()); // one instrument
    let rec = bank.len() as u32 + 4;
    bank.extend_from_slice(&(1 | rec << 8).to_le_bytes());
    bank.extend_from_slice(&0u16.to_le_bytes()); // swav 0
    bank.extend_from_slice(&0u16.to_le_bytes()); // swar slot 0
    bank.extend_from_slice(&[60, 127, 127, 127, 127, 64]);

    let wave: Vec<u8> = (0..64)
        .map(|i| if i % 16 < 8 { 0x40 } else { 0xC0 })
        .collect();
    let mut swar = header(b"SWAR", 0, 1);
    swar.extend_from_slice(b"DATA");
    swar.extend_from_slice(&0u32.to_le_bytes());
    swar.extend_from_slice(&[0u8; 32]);
    swar.extend_from_slice(&1u32.to_le_bytes());
    let off = swar.len() as u32 + 4;
    swar.extend_from_slice(&off.to_le_bytes());
    swar.extend_from_slice(&[0, 1]); // PCM8, loop
    swar.extend_from_slice(&16_384u16.to_le_bytes()); // rate
    swar.extend_from_slice(&1023u16.to_le_bytes()); // timer
    swar.extend_from_slice(&0u16.to_le_bytes()); // loop start (words)
    swar.extend_from_slice(&16u32.to_le_bytes()); // loop length (words)
    swar.extend_from_slice(&wave);
    (seq, bank, swar)
}

#[test]
fn a_note_starts_a_channel_and_renders_audio() {
    let (seq, bank, swar) = synthetic();
    for variant in [Variant::NITRO_2, Variant::NITRO_4] {
        let data = SequenceData::sseq(&seq, &bank, [Some(&swar), None, None, None]);
        let mut r = Renderer::new(&data, variant).unwrap();
        let mut pcm = Vec::new();
        let mut started = None;
        for t in 0..400 {
            r.tick();
            let regs = r.registers();
            if started.is_none() && regs.chunks(16).take(16).any(|c| c[3] & 0x80 != 0) {
                started = Some(t);
            }
            r.render_interval(&mut pcm);
            if r.is_finished() {
                break;
            }
        }
        let t = started.expect("a channel starts");
        assert!(t <= 3, "started at tick {t}");
        assert!(r.is_finished(), "the note is released and ends");
        assert!(pcm.iter().any(|&s| s != 0));
        // the channel plays the wave at its own timer (key = original key)
        let tmr = r.layout();
        assert!(tmr.wave_archives[0] > tmr.bank);
    }
}
