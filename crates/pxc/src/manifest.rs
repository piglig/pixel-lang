//! The `MANI` section: canonical JSON, keys sorted, no whitespace, no unknown keys.

use serde::{Deserialize, Serialize};

use crate::error::{fail, Error, Result};
use crate::limits::*;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Manifest {
    pub title: String,
    #[serde(default)]
    pub author: String,
    /// Entry module, a path inside `SRC_`.
    #[serde(default = "default_entry")]
    pub entry: String,
    /// Language version the sources target, e.g. "0.2".
    #[serde(default = "default_language")]
    pub language: String,
    #[serde(default)]
    pub seed: u64,
    #[serde(default = "default_tick_rate")]
    pub tick_rate: u32,
    /// The flow that drives the world.
    pub flow: String,
    /// Default view; absent for worlds without one yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<String>,
    #[serde(default)]
    pub cover: CoverSpec,
}

// Defaults for fields a project file may leave out. A packed manifest always spells
// out every field, since its bytes must be canonical.

/// The language version this toolchain implements.
pub const LANGUAGE: &str = "0.2";

fn default_entry() -> String {
    "main.pxl".into()
}

fn default_language() -> String {
    LANGUAGE.into()
}

fn default_tick_rate() -> u32 {
    20
}

impl Default for CoverSpec {
    fn default() -> Self {
        CoverSpec {
            tick: 60,
            color: "#000000".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CoverSpec {
    /// Tick at which the cover is rendered.
    pub tick: u64,
    /// Solid fill used until a view can render the cover, `#rrggbb`.
    pub color: String,
}

impl Manifest {
    pub fn validate(&self) -> Result<()> {
        text("manifest.title", "title", &self.title, 1, MAX_TITLE_CHARS)?;
        text(
            "manifest.author",
            "author",
            &self.author,
            0,
            MAX_AUTHOR_CHARS,
        )?;
        crate::archive::check_path(&self.entry)
            .map_err(|e| Error::new("manifest.entry", e.message))?;
        if !self.entry.ends_with(".pxl") {
            return fail("manifest.entry", "entry must be a .pxl file");
        }
        let lang_ok = !self.language.is_empty()
            && self.language.len() <= 16
            && self
                .language
                .bytes()
                .all(|b| b.is_ascii_digit() || b == b'.');
        if !lang_ok {
            return fail("manifest.language", "language must look like 0.2");
        }
        if self.seed > MAX_SEED {
            return fail("manifest.seed", format!("seed must be at most {MAX_SEED}"));
        }
        if !(1..=MAX_TICK_RATE).contains(&self.tick_rate) {
            return fail(
                "manifest.tickRate",
                format!("tickRate must be 1-{MAX_TICK_RATE}"),
            );
        }
        ident("manifest.flow", &self.flow)?;
        if let Some(view) = &self.view {
            ident("manifest.view", view)?;
        }
        if self.cover.tick > MAX_COVER_TICK {
            return fail(
                "manifest.cover",
                format!("cover.tick must be at most {MAX_COVER_TICK}"),
            );
        }
        self.cover.rgb()?;
        Ok(())
    }

    /// Canonical bytes: keys sorted, no whitespace.
    pub fn encode(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let value =
            serde_json::to_value(self).map_err(|e| Error::new("manifest.encode", e.to_string()))?;
        // serde_json::Map is a BTreeMap without the preserve_order feature, so keys come out sorted.
        serde_json::to_vec(&value).map_err(|e| Error::new("manifest.encode", e.to_string()))
    }

    /// Parses canonical bytes; anything that would not re-encode identically is rejected.
    pub fn decode(bytes: &[u8]) -> Result<Manifest> {
        let manifest = Self::parse(bytes)?;
        if manifest.encode()? != bytes {
            return fail("manifest.noncanonical", "manifest is not in canonical form");
        }
        Ok(manifest)
    }

    /// Parses any valid JSON spelling (used for project files people edit by hand).
    pub fn parse(bytes: &[u8]) -> Result<Manifest> {
        check_depth(bytes)?;
        let manifest: Manifest = serde_json::from_slice(bytes)
            .map_err(|e| Error::new("manifest.syntax", e.to_string()))?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Indented, sorted JSON for project files.
    pub fn to_pretty(&self) -> Result<String> {
        let value =
            serde_json::to_value(self).map_err(|e| Error::new("manifest.encode", e.to_string()))?;
        serde_json::to_string_pretty(&value)
            .map_err(|e| Error::new("manifest.encode", e.to_string()))
    }
}

impl CoverSpec {
    pub fn rgb(&self) -> Result<[u8; 3]> {
        let c = self.color.as_bytes();
        let hex = |b: u8| (b as char).to_digit(16);
        if c.len() != 7
            || c[0] != b'#'
            || !c[1..]
                .iter()
                .all(|&b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return fail(
                "manifest.cover",
                "cover.color must be #rrggbb in lowercase hex",
            );
        }
        let mut out = [0u8; 3];
        for (i, slot) in out.iter_mut().enumerate() {
            let hi = hex(c[1 + 2 * i]).unwrap_or(0);
            let lo = hex(c[2 + 2 * i]).unwrap_or(0);
            *slot = (hi * 16 + lo) as u8;
        }
        Ok(out)
    }
}

fn text(code: &'static str, name: &str, value: &str, min: usize, max: usize) -> Result<()> {
    let n = value.chars().count();
    if n < min || n > max {
        return fail(code, format!("{name} must be {min}-{max} characters"));
    }
    if value.chars().any(char::is_control) {
        return fail(code, format!("{name} may not contain control characters"));
    }
    Ok(())
}

fn ident(code: &'static str, value: &str) -> Result<()> {
    let mut chars = value.chars();
    let first_ok = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_');
    let rest_ok = chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !first_ok || !rest_ok || value.len() > MAX_IDENT_CHARS {
        return fail(code, format!("{value:?} is not an identifier"));
    }
    Ok(())
}

/// Rejects JSON nested deeper than MAX_JSON_DEPTH before any parser recurses into it.
fn check_depth(bytes: &[u8]) -> Result<()> {
    let (mut depth, mut in_string, mut escaped) = (0usize, false, false);
    for &b in bytes {
        if in_string {
            match (escaped, b) {
                (true, _) => escaped = false,
                (false, b'\\') => escaped = true,
                (false, b'"') => in_string = false,
                _ => {}
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'[' | b'{' => {
                depth += 1;
                if depth > MAX_JSON_DEPTH {
                    return fail(
                        "manifest.depth",
                        format!("JSON nested deeper than {MAX_JSON_DEPTH}"),
                    );
                }
            }
            b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    Ok(())
}
