//! Decode only the transaction boundaries needed to recompute the N3 Merkle
//! root. Execution, fees and transaction witnesses belong to each replay VM.
use anyhow::{bail, ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::collections::HashSet;

struct Reader<'a>(&'a [u8]);
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (head, rest) = self
            .0
            .split_at_checked(n)
            .context("Truncated N3 transaction")?;
        self.0 = rest;
        Ok(head)
    }
    fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn count(&mut self, max: usize) -> Result<usize> {
        let n = match self.byte()? {
            0xfd => {
                let n = u16::from_le_bytes(self.take(2)?.try_into()?) as usize;
                ensure!(n >= 253, "Noncanonical integer");
                n
            }
            0xfe => {
                let n = u32::from_le_bytes(self.take(4)?.try_into()?) as usize;
                ensure!(n > 65535, "Noncanonical integer");
                n
            }
            0xff => bail!("Oversized N3 field"),
            n => n as usize,
        };
        ensure!(n <= max, "N3 field exceeds its limit");
        Ok(n)
    }
    fn field(&mut self, max: usize) -> Result<()> {
        let len = self.count(max)?;
        self.take(len)?;
        Ok(())
    }
    fn rule(&mut self, depth: u8) -> Result<()> {
        ensure!(depth > 0, "Invalid witness rule depth");
        match self.byte()? {
            0 => ensure!(self.byte()? <= 1, "Invalid boolean"),
            1 => self.rule(depth - 1)?,
            2 | 3 => {
                let n = self.count(16)?;
                ensure!(n > 0, "Empty rule");
                for _ in 0..n {
                    self.rule(depth - 1)?;
                }
            }
            0x18 | 0x28 => {
                self.take(20)?;
            }
            0x19 | 0x29 => {
                self.take(33)?;
            }
            0x20 => {}
            _ => bail!("Unknown witness rule"),
        }
        Ok(())
    }
    fn signer(&mut self) -> Result<()> {
        self.take(20)?;
        let scope = self.byte()?;
        ensure!(scope == 0x80 || scope & !0x71 == 0, "Invalid signer scope");
        for (bit, width) in [(0x10, 20), (0x20, 33)] {
            if scope & bit != 0 {
                let n = self.count(16)?;
                self.take(n * width)?;
            }
        }
        if scope & 0x40 != 0 {
            for _ in 0..self.count(16)? {
                ensure!(self.byte()? <= 1, "Invalid rule action");
                self.rule(3)?;
            }
        }
        Ok(())
    }
    fn transaction(&mut self) -> Result<[u8; 32]> {
        let start = self.0;
        ensure!(self.byte()? == 0, "Unsupported transaction version");
        self.take(24)?;
        let n = self.count(16)?;
        ensure!(n != 0, "Transaction without a signer");
        for _ in 0..n {
            self.signer()?;
        }
        for _ in 0..self.count(16 - n)? {
            match self.byte()? {
                1 => {}
                0x11 => {
                    self.take(9)?;
                    self.field(65535)?;
                }
                0x20 => {
                    self.take(4)?;
                }
                0x21 => {
                    self.take(32)?;
                }
                0x22 => {
                    self.take(1)?;
                }
                0xe0..=0xff => self.field(65535)?,
                _ => bail!("Unknown transaction attribute"),
            }
        }
        let len = self.count(65535)?;
        ensure!(len > 0, "Empty transaction script");
        self.take(len)?;
        let hash = Sha256::digest(&start[..start.len() - self.0.len()]);
        ensure!(self.count(16)? == n, "Wrong transaction witness count");
        for _ in 0..n {
            self.field(4096)?;
            self.field(4096)?;
        }
        Ok(hash.into())
    }
}

pub(super) fn verify(payload: &[u8], expected: &[u8]) -> Result<usize> {
    let mut reader = Reader(payload);
    let n = reader.count(65535)?;
    ensure!(n <= payload.len() / 52, "Impossible transaction count");
    let mut hashes = Vec::with_capacity(n);
    let mut seen = HashSet::with_capacity(n);
    for _ in 0..n {
        let hash = reader.transaction()?;
        ensure!(seen.insert(hash), "Duplicate transaction");
        hashes.push(hash);
    }
    ensure!(reader.0.is_empty(), "Trailing bytes after N3 transactions");
    while hashes.len() > 1 {
        let mut next = Vec::with_capacity(hashes.len().div_ceil(2));
        for pair in hashes.chunks(2) {
            let hash = Sha256::new()
                .chain_update(pair[0])
                .chain_update(pair.get(1).unwrap_or(&pair[0]))
                .finalize();
            next.push(Sha256::digest(hash).into());
        }
        hashes = next;
    }
    ensure!(
        hashes.first().unwrap_or(&[0; 32]) == expected,
        "Block transaction Merkle root mismatch"
    );
    Ok(n)
}

#[cfg(test)]
#[path = "../../../tests/unit/core/block_cache.rs"]
mod tests;
