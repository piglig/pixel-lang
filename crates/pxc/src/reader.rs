use crate::error::{fail, Result};

/// Bounds-checked little-endian reader. Every read failure carries the caller's code.
pub(crate) struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
    code: &'static str,
}

impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8], code: &'static str) -> Self {
        Reader { bytes, at: 0, code }
    }

    pub fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        match self.at.checked_add(n) {
            Some(end) if end <= self.bytes.len() => {
                let out = &self.bytes[self.at..end];
                self.at = end;
                Ok(out)
            }
            _ => fail(self.code, format!("needed {n} bytes at offset {}", self.at)),
        }
    }

    pub fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        let mut out = [0u8; N];
        out.copy_from_slice(self.take(N)?);
        Ok(out)
    }

    pub fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.array()?))
    }

    pub fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    pub fn rest(&mut self) -> &'a [u8] {
        let out = &self.bytes[self.at..];
        self.at = self.bytes.len();
        out
    }

    pub fn finish(&self) -> Result<()> {
        if self.at == self.bytes.len() {
            Ok(())
        } else {
            fail(
                self.code,
                format!("{} trailing bytes", self.bytes.len() - self.at),
            )
        }
    }
}
