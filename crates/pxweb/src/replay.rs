//! Replays: the events of a run, by tick, with state hashes that prove where it went.
//!
//! ```text
//! pixellang replay 1
//! tick 3 Some(Request(3))
//! tick 40 Some(Open)
//! hash 256 9f2c...
//! end 300 41ab...
//! ```
//!
//! `tick N args` gives the step arguments for tick N, in event literal syntax; ticks
//! without a line get no input (None for every Option parameter). `hash N h` is the
//! running trace once N ticks have run: a SHA-256 chain that folds in every tick's state
//! and output, so any difference along the way shows. `end N h` closes a run of N ticks.
//! A file with only `tick` lines is an event script, which `pixel run --events` accepts.

use std::collections::BTreeMap;

pub const HEADER: &str = "pixellang replay 1";
/// A state hash is recorded every this many ticks.
pub const HASH_EVERY: i64 = 256;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Replay {
    pub events: BTreeMap<i64, String>,
    pub hashes: Vec<(i64, String)>,
    /// Ticks covered, and the hash after the last one. None for event scripts.
    pub end: Option<(i64, String)>,
}

fn hex_ok(h: &str) -> bool {
    h.len() == 64
        && h.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl Replay {
    pub fn parse(text: &str) -> Result<Replay, String> {
        let mut r = Replay::default();
        let mut lines = text
            .lines()
            .enumerate()
            .map(|(i, l)| (i + 1, l.trim()))
            .filter(|(_, l)| !l.is_empty() && !l.starts_with('#'));
        let first = lines.next();
        let mut pending = match first {
            Some((_, l)) if l == HEADER => None,
            other => other,
        };
        loop {
            let Some((n, line)) = pending.take().or_else(|| lines.next()) else {
                break;
            };
            let bad = |why: &str| Err(format!("line {n}: {why}"));
            let (word, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
            let rest = rest.trim();
            let (num, tail) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
            let Ok(tick) = num.parse::<i64>() else {
                return bad("expected a tick number");
            };
            if tick < 0 {
                return bad("ticks are not negative");
            }
            let tail = tail.trim();
            match word {
                "tick" => {
                    if tail.is_empty() {
                        return bad("tick needs the event arguments");
                    }
                    if r.events.insert(tick, tail.to_string()).is_some() {
                        return bad("this tick already has an event");
                    }
                }
                "hash" | "end" => {
                    if !hex_ok(tail) {
                        return bad("expected a lowercase SHA-256 in hex");
                    }
                    if word == "hash" {
                        r.hashes.push((tick, tail.to_string()));
                    } else {
                        if r.end.is_some() {
                            return bad("end appears twice");
                        }
                        r.end = Some((tick, tail.to_string()));
                    }
                }
                _ => return bad("expected `tick`, `hash` or `end`"),
            }
        }
        if let Some((end, _)) = &r.end {
            if r.events.keys().any(|t| t >= end) || r.hashes.iter().any(|(t, _)| t > end) {
                return Err("events or hashes lie beyond the end of the replay".into());
            }
        }
        Ok(r)
    }

    pub fn to_text(&self) -> String {
        let mut out = format!("{HEADER}\n");
        for (t, args) in &self.events {
            out.push_str(&format!("tick {t} {args}\n"));
        }
        for (t, h) in &self.hashes {
            out.push_str(&format!("hash {t} {h}\n"));
        }
        if let Some((t, h)) = &self.end {
            out.push_str(&format!("end {t} {h}\n"));
        }
        out
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
