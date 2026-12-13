//! Register-write replay stream for a hardware/emulator cross-check, and for an
//! `nds-spu`-only golden corpus (see that crate's README, "Golden testing"): renders one
//! sequence and writes (1) the crate's mixed PCM (`<out>.pcm`, stereo i16 at the hardware
//! rate), (2) the register writes per driver tick (`<out>.stream`: u32 ticks, then per
//! tick u16 count, u16 0, and per write u8 size, u8 0, u16 offset from 0x04000400, u32
//! value) with every source address moved by `delta` so the data fits a 4 MB DS main
//! memory, (3) the data block (`<out>.data`: the canonical layout from DATA_BASE), and (4)
//! one 0x120-byte register-file snapshot per tick (`<out>.regs`), the golden an
//! `nds_spu`-only replay of `.stream` (no sequencer at all) is checked against.
//!
//! `snd_replay <seq> <offset> <bank> <swar0,swar1,..|-> <ticks> <variant-json> <delta-hex> <out>`
use nds_spu::Bus;
use nitro_sequencer::{Renderer, SequenceData, Variant, DATA_BASE};

fn hex_tail(s: &str) -> [u8; 512] {
    let mut t = [0u8; 512];
    for (i, b) in t.iter_mut().enumerate() {
        *b = s
            .get(2 * i..2 * i + 2)
            .and_then(|h| u8::from_str_radix(h, 16).ok())
            .unwrap_or(0);
    }
    t
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let rd = |p: &str| std::fs::read(p).unwrap();
    let seq = rd(&a[1]);
    let offset: u32 = a[2].parse().unwrap();
    let bank = rd(&a[3]);
    let sw: Vec<Option<Vec<u8>>> = a[4]
        .split(',')
        .map(|p| {
            if p == "-" || p.is_empty() {
                None
            } else {
                Some(rd(p))
            }
        })
        .chain(std::iter::repeat(None))
        .take(4)
        .collect();
    let ticks: u32 = a[5].parse().unwrap();
    let vj: serde_json::Value = serde_json::from_str(&a[6]).unwrap();
    let delta = u32::from_str_radix(a[7].trim_start_matches("0x"), 16).unwrap();
    let out = &a[8];
    let mut v = Variant::NITRO_4;
    let b = |k: &str| vj[k].as_bool().unwrap();
    v.prepared_start = b("prepared_start");
    v.pan_range = b("pan_range");
    v.volume_clamp = b("volume_clamp");
    v.tie_detaches = b("tie_detaches");
    v.porta_releases = b("porta_releases");
    v.mute_command = b("mute_command");
    v.release_disable = b("release_disable");
    v.absolute_wave_offsets = b("absolute_wave_offsets");
    v.inst_kind5 = b("inst_kind5");
    v.channel_lengths = b("channel_lengths");
    v.linear_db_table = b("linear_db_table");
    v.db_zero = vj["db_zero"].as_i64().unwrap() as i16;
    v.rodata_tail = hex_tail(vj["rodata_tail"].as_str().unwrap());
    let data = SequenceData {
        seq: &seq,
        offset,
        bank: &bank,
        wave_archives: [
            sw[0].as_deref(),
            sw[1].as_deref(),
            sw[2].as_deref(),
            sw[3].as_deref(),
        ],
    };
    let mut r = Renderer::new(&data, v).unwrap();
    r.hardware_mut().log_writes(true);
    let mut stream: Vec<u8> = Vec::new();
    stream.extend_from_slice(&ticks.to_le_bytes());
    let mut pcm: Vec<i16> = Vec::new();
    // one golden snapshot per tick: the 0x120-byte register file after that tick, for an
    // nds-spu-only replay (writes from `.stream` into a bare `Hardware`, no sequencer) to
    // check against without depending on this crate at all.
    let mut regs: Vec<u8> = Vec::new();
    for t in 0..ticks {
        r.tick();
        regs.extend_from_slice(r.registers());
        let mut w = r.hardware_mut().take_writes();
        if t == 0 {
            // the init writes before logging: SOUNDCNT enable + master volume
            w.insert(
                0,
                nds_spu::RegWrite {
                    addr: 0x0400_0500,
                    size: 2,
                    value: 0x807F,
                },
            );
        }
        stream.extend_from_slice(&(w.len() as u16).to_le_bytes());
        stream.extend_from_slice(&0u16.to_le_bytes());
        for x in w {
            let mut val = x.value;
            let off = x.addr - 0x0400_0400;
            if off < 0x100 && off % 16 == 4 && x.size == 4 && val >= DATA_BASE {
                val -= delta;
            }
            stream.push(x.size);
            stream.push(0);
            stream.extend_from_slice(&(off as u16).to_le_bytes());
            stream.extend_from_slice(&val.to_le_bytes());
        }
        r.render_interval(&mut pcm);
    }
    let lay = r.layout();
    let end = lay
        .wave_archives
        .iter()
        .zip(data.wave_archives.iter())
        .filter_map(|(a, d)| d.map(|d| a + d.len() as u32))
        .max()
        .unwrap_or(lay.bank + bank.len() as u32);
    let blob: Vec<u8> = (DATA_BASE..end).map(|x| r.memory().read8(x)).collect();
    std::fs::write(format!("{out}.stream"), &stream).unwrap();
    std::fs::write(format!("{out}.data"), &blob).unwrap();
    std::fs::write(format!("{out}.regs"), &regs).unwrap();
    let pb: Vec<u8> = pcm.iter().flat_map(|s| s.to_le_bytes()).collect();
    std::fs::write(format!("{out}.pcm"), &pb).unwrap();
    println!(
        "{} ticks, {} stream bytes, {} data bytes, {} regs bytes, {} frames",
        ticks,
        stream.len(),
        blob.len(),
        regs.len(),
        pcm.len() / 2
    );
}
