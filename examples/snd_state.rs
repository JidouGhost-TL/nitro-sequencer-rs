//! Batch renderer for the golden gate: reads one JSON job per stdin line and prints one JSON
//! result per line with the tick count and the SHA-256 of the per-tick register states.
//!
//! Job: `{"variant": "nitro2" | "nitro4" | {..switches..}, "ticks": N, "seq": PATH,
//! "offset": N, "bank": PATH, "swars": [PATH | null; 4], "dump": PATH?}`.
use std::io::{BufRead, Write};

use nitro_sequencer::{Renderer, SequenceData, Variant};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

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

fn variant(v: &Value) -> Variant {
    match v {
        Value::String(s) if s == "nitro2" => Variant::NITRO_2,
        Value::Object(m) => {
            let mut x = if m.get("base").and_then(Value::as_str) == Some("nitro2") {
                Variant::NITRO_2
            } else {
                Variant::NITRO_4
            };
            let b = |k: &str, d: bool| m.get(k).and_then(Value::as_bool).unwrap_or(d);
            x.prepared_start = b("prepared_start", x.prepared_start);
            x.pan_range = b("pan_range", x.pan_range);
            x.volume_clamp = b("volume_clamp", x.volume_clamp);
            x.tie_detaches = b("tie_detaches", x.tie_detaches);
            x.porta_releases = b("porta_releases", x.porta_releases);
            x.channel_lengths = b("channel_lengths", x.channel_lengths);
            x.linear_db_table = b("linear_db_table", x.linear_db_table);
            if let Some(h) = m.get("rodata_tail").and_then(Value::as_str) {
                x.rodata_tail = hex_tail(h);
            }
            if let Some(z) = m.get("db_zero").and_then(Value::as_i64) {
                x.db_zero = z as i16;
            }
            x.mute_command = b("mute_command", x.mute_command);
            x.release_disable = b("release_disable", x.release_disable);
            x.absolute_wave_offsets = b("absolute_wave_offsets", x.absolute_wave_offsets);
            x.inst_kind5 = b("inst_kind5", x.inst_kind5);
            x.porta_releases = b("porta_releases", x.porta_releases);
            x
        }
        _ => Variant::NITRO_4,
    }
}

fn variant_json(v: &Variant) -> Value {
    json!({
        "prepared_start": v.prepared_start, "pan_range": v.pan_range, "volume_clamp": v.volume_clamp,
        "tie_detaches": v.tie_detaches, "porta_releases": v.porta_releases,
        "mute_command": v.mute_command, "release_disable": v.release_disable,
        "absolute_wave_offsets": v.absolute_wave_offsets, "inst_kind5": v.inst_kind5,
        "channel_lengths": v.channel_lengths, "db_zero": v.db_zero,
        "linear_db_table": v.linear_db_table,
        "rodata_tail": v.rodata_tail.iter().map(|b| format!("{b:02x}")).collect::<String>(),
    })
}

fn run(job: &Value) -> Result<Value, String> {
    if let Some(p) = job["detect"].as_str() {
        let arm7 = std::fs::read(p).map_err(|e| e.to_string())?;
        return Ok(match Variant::detect(&arm7) {
            Some(v) => json!({"variant": variant_json(&v)}),
            None => json!({"variant": null}),
        });
    }
    let rd = |k: &str| -> Result<Vec<u8>, String> {
        std::fs::read(job[k].as_str().ok_or(k)?).map_err(|e| format!("{k}: {e}"))
    };
    let seq = rd("seq")?;
    let bank = rd("bank")?;
    let mut swars: Vec<Option<Vec<u8>>> = vec![None, None, None, None];
    if let Some(a) = job["swars"].as_array() {
        for (i, p) in a.iter().enumerate().take(4) {
            if let Some(p) = p.as_str() {
                swars[i] = Some(std::fs::read(p).map_err(|e| e.to_string())?);
            }
        }
    }
    let wa = [
        swars[0].as_deref(),
        swars[1].as_deref(),
        swars[2].as_deref(),
        swars[3].as_deref(),
    ];
    let data = SequenceData {
        seq: &seq,
        offset: job["offset"].as_u64().unwrap_or(0) as u32,
        bank: &bank,
        wave_archives: wa,
    };
    let mut r = Renderer::new(&data, variant(&job["variant"])).map_err(|e| e.to_string())?;
    let ticks = job["ticks"].as_u64().unwrap_or(2000);
    let mut h = Sha256::new();
    let mut dump = Vec::new();
    let want_dump = job["dump"].as_str().is_some();
    let mut n = 0u64;
    for _ in 0..ticks {
        r.tick();
        h.update(r.registers());
        if want_dump {
            dump.extend_from_slice(r.registers());
        }
        n += 1;
        if r.driver().runaway {
            return Err("a track loops without waiting (the retail driver never returns)".into());
        }
        if r.is_finished() {
            break;
        }
    }
    if let Some(p) = job["dump"].as_str() {
        std::fs::write(p, &dump).map_err(|e| e.to_string())?;
    }
    let hx: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
    Ok(json!({"ticks": n, "state_sha256": hx}))
}

fn main() {
    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let line = line.unwrap();
        if line.trim().is_empty() {
            continue;
        }
        let res = match serde_json::from_str::<Value>(&line) {
            Ok(job) => match run(&job) {
                Ok(v) => v,
                Err(e) => json!({"error": e}),
            },
            Err(e) => json!({"error": e.to_string()}),
        };
        writeln!(out, "{res}").unwrap();
        out.flush().unwrap();
    }
}
