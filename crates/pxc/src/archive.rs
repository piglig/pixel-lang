//! A flat, canonical file archive used by the `SRC_` and `INPT` sections.
//!
//! Layout (little-endian): `u32 count`, then per file `u16 path_len`, path bytes,
//! `u32 data_len`, data. Files are sorted by path bytes, strictly ascending.

use crate::error::{fail, Result};
use crate::limits::{MAX_FILES, MAX_PATH_BYTES, MAX_PATH_DEPTH};
use crate::reader::Reader;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Archive {
    files: Vec<(String, Vec<u8>)>,
}

impl Archive {
    pub fn new() -> Self {
        Archive::default()
    }

    /// Adds a file, keeping the archive sorted. Rejects unsafe paths and duplicates,
    /// including names that differ only in ASCII case.
    pub fn insert(&mut self, path: &str, data: Vec<u8>) -> Result<()> {
        check_path(path)?;
        if self.files.len() >= MAX_FILES {
            return fail("archive.files", format!("more than {MAX_FILES} files"));
        }
        let folded = path.to_ascii_lowercase();
        if self
            .files
            .iter()
            .any(|(p, _)| p.to_ascii_lowercase() == folded)
        {
            return fail("archive.duplicate", format!("duplicate path {path}"));
        }
        let at = self
            .files
            .partition_point(|(p, _)| p.as_bytes() < path.as_bytes());
        self.files.insert(at, (path.to_string(), data));
        Ok(())
    }

    pub fn get(&self, path: &str) -> Option<&[u8]> {
        self.files
            .iter()
            .find(|(p, _)| p == path)
            .map(|(_, d)| d.as_slice())
    }

    pub fn files(&self) -> impl Iterator<Item = (&str, &[u8])> {
        self.files.iter().map(|(p, d)| (p.as_str(), d.as_slice()))
    }

    pub fn len(&self) -> usize {
        self.files.len()
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&(self.files.len() as u32).to_le_bytes());
        for (path, data) in &self.files {
            out.extend_from_slice(&(path.len() as u16).to_le_bytes());
            out.extend_from_slice(path.as_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(data);
        }
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Archive> {
        let mut r = Reader::new(bytes, "archive.truncated");
        let count = r.u32()? as usize;
        if count > MAX_FILES {
            return fail(
                "archive.files",
                format!("{count} files, at most {MAX_FILES}"),
            );
        }
        let mut files: Vec<(String, Vec<u8>)> = Vec::with_capacity(count);
        for _ in 0..count {
            let path_len = r.u16()? as usize;
            let path = std::str::from_utf8(r.take(path_len)?)
                .map_err(|_| crate::Error::new("archive.path", "path is not UTF-8"))?
                .to_string();
            check_path(&path)?;
            let data_len = r.u32()? as usize;
            let data = r.take(data_len)?.to_vec();
            if let Some((prev, _)) = files.last() {
                if prev.as_bytes() >= path.as_bytes() {
                    return fail("archive.order", format!("{path} is out of order"));
                }
            }
            let folded = path.to_ascii_lowercase();
            if files.iter().any(|(p, _)| p.to_ascii_lowercase() == folded) {
                return fail("archive.duplicate", format!("duplicate path {path}"));
            }
            files.push((path, data));
        }
        r.finish()?;
        Ok(Archive { files })
    }
}

const RESERVED: [&str; 22] = [
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// A path that is safe to create under any directory on Windows, macOS and Linux:
/// `/`-separated components of `[A-Za-z0-9._-]`, none hidden, none a Windows device name.
pub fn check_path(path: &str) -> Result<()> {
    let bad = |why: &str| fail("archive.path", format!("{path:?}: {why}"));
    if path.is_empty() || path.len() > MAX_PATH_BYTES {
        return bad("length must be 1-255 bytes");
    }
    let parts: Vec<&str> = path.split('/').collect();
    if parts.len() > MAX_PATH_DEPTH {
        return bad("too deep");
    }
    for part in parts {
        if part.is_empty() {
            return bad("empty component");
        }
        if !part
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-')
        {
            return bad("only A-Z a-z 0-9 . _ - are allowed");
        }
        if part.starts_with('.') || part.ends_with('.') {
            return bad("components may not start or end with '.'");
        }
        let stem = part.split('.').next().unwrap_or(part).to_ascii_lowercase();
        if RESERVED.contains(&stem.as_str()) {
            return bad("reserved device name");
        }
    }
    Ok(())
}
