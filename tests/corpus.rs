//! Golden-corpus test over real Nintendo DS sound data.
//!
//! Each sample of the `snd-synth-render` key is one sequence of a retail SDAT with its
//! bank and wave archives, packed in a plain container (`SNDB`: version, sequence offset,
//! file count, then (tag, length) per file and the files: tag 0 the SSEQ/SSAR, 1 the SBNK,
//! 2 + slot the SWARs). Its golden is the SHA-256 of the per-tick sound-register states that
//! the title's own ARM7 SND driver produced, run in an emulator by the ds-research harness
//! with the canonical drive this crate's `Renderer` documents. The digest renders the same
//! sequence with this crate and records the tick count and the state hash.
//!
//! Samples and goldens live only in the external corpus (`FORMATKIT_CORPUS_DIR`), never in
//! this repository; with the variable unset the test skips. Set `FORMATKIT_CORPUS_REQUIRED=1`
//! to make a missing corpus or an empty key a failure.

use formatkit_corpus_test::{hash_bytes, run_dir, Args, Digest};
use nitro_sequencer::{Renderer, SequenceData, Variant};
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};

type Res<T> = formatkit_core::Result<T>;

fn malformed(what: &str, e: impl std::fmt::Display) -> formatkit_core::Error {
    formatkit_core::Error::Malformed(format!("{what}: {e}"))
}

fn u32_at(b: &[u8], o: usize) -> Res<u32> {
    b.get(o..o + 4)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
        .ok_or_else(|| malformed("container", "truncated"))
}

struct Bundle<'a> {
    offset: u32,
    seq: &'a [u8],
    bank: &'a [u8],
    swars: [Option<&'a [u8]>; 4],
}

fn unpack(b: &[u8]) -> Res<Bundle<'_>> {
    if b.get(..4) != Some(b"SNDB") || u32_at(b, 4)? != 1 {
        return Err(malformed("container", "not an SNDB v1 container"));
    }
    let offset = u32_at(b, 8)?;
    let n = u32_at(b, 12)? as usize;
    let mut pos = 16 + 8 * n;
    let (mut seq, mut bank, mut swars) = (None, None, [None; 4]);
    for i in 0..n {
        let tag = u32_at(b, 16 + 8 * i)?;
        let len = u32_at(b, 20 + 8 * i)? as usize;
        let d = b
            .get(pos..pos + len)
            .ok_or_else(|| malformed("container", "file past the end"))?;
        pos += len;
        match tag {
            0 => seq = Some(d),
            1 => bank = Some(d),
            2..=5 => swars[(tag - 2) as usize] = Some(d),
            _ => return Err(malformed("container", "unknown tag")),
        }
    }
    Ok(Bundle {
        offset,
        seq: seq.ok_or_else(|| malformed("container", "no sequence"))?,
        bank: bank.ok_or_else(|| malformed("container", "no bank"))?,
        swars,
    })
}

/// The driver build: the switch object `Variant::detect` reported for the sample's title.
fn variant(v: &Value) -> Res<Variant> {
    let m = v
        .as_object()
        .ok_or_else(|| malformed("variant", "not an object"))?;
    let b = |k: &str| -> Res<bool> {
        m.get(k)
            .and_then(Value::as_bool)
            .ok_or_else(|| malformed("variant", format!("missing {k}")))
    };
    let mut x = Variant::NITRO_4;
    x.prepared_start = b("prepared_start")?;
    x.pan_range = b("pan_range")?;
    x.volume_clamp = b("volume_clamp")?;
    x.tie_detaches = b("tie_detaches")?;
    x.porta_releases = b("porta_releases")?;
    x.mute_command = b("mute_command")?;
    x.release_disable = b("release_disable")?;
    x.absolute_wave_offsets = b("absolute_wave_offsets")?;
    x.inst_kind5 = b("inst_kind5")?;
    x.channel_lengths = b("channel_lengths")?;
    x.linear_db_table = b("linear_db_table")?;
    x.db_zero = m
        .get("db_zero")
        .and_then(Value::as_i64)
        .ok_or_else(|| malformed("variant", "missing db_zero"))? as i16;
    let h = m
        .get("rodata_tail")
        .and_then(Value::as_str)
        .ok_or_else(|| malformed("variant", "missing rodata_tail"))?;
    x.rodata_tail = hex_tail(h);
    Ok(x)
}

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

struct Render;

impl Digest for Render {
    fn digest(&self, bytes: &[u8], args: &Args) -> Res<Value> {
        let b = unpack(bytes)?;
        let variant = variant(
            args.get("variant")
                .ok_or_else(|| malformed("args", "no variant"))?,
        )?;
        let ticks = args
            .u32("ticks")
            .ok_or_else(|| malformed("args", "missing ticks"))?;
        let data = SequenceData {
            seq: b.seq,
            offset: b.offset,
            bank: b.bank,
            wave_archives: b.swars,
        };
        let mut r = Renderer::new(&data, variant).map_err(|e| malformed("load", e))?;
        let mut h = Sha256::new();
        let mut n = 0u64;
        for _ in 0..ticks {
            r.tick();
            h.update(r.registers());
            n += 1;
            if r.is_finished() {
                break;
            }
        }
        let state: String = h.finalize().iter().map(|x| format!("{x:02x}")).collect();
        Ok(json!({
            "file_hash": hash_bytes(bytes),
            "state_sha256": state,
            "ticks": n,
        }))
    }
}

#[test]
fn sequences_match_retail_driver() {
    run_dir("snd-synth-render", &Render);
}
