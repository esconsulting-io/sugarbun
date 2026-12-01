//! Fixed ingestion budgets shared by CLI, C, Rust and preparation helpers.
use std::io::{self, Read};
use std::path::Path;

pub const MAX_SOURCE_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_ARTIFACT_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_MODULES: usize = 1024;
pub const MAX_TOTAL_SOURCE_BYTES: usize = 32 * 1024 * 1024;

pub fn check_size(size: usize, cap: usize) -> io::Result<()> {
    if size > cap {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("preparation input exceeds {cap}-byte budget"),
        ))
    } else {
        Ok(())
    }
}

pub fn read(path: &Path, cap: usize) -> io::Result<Vec<u8>> {
    // Bind the check to the opened descriptor. No FIFO, device or symlink
    // substituted after canonicalization is accepted.
    let path = std::fs::canonicalize(path)?;
    crate::permissions::read_bounded(&path, std::slice::from_ref(&path), cap)
}

pub fn text(path: &Path, cap: usize) -> io::Result<String> {
    String::from_utf8(read(path, cap)?).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

pub fn stream(reader: impl Read, cap: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(cap as u64 + 1).read_to_end(&mut bytes)?;
    check_size(bytes.len(), cap)?;
    Ok(bytes)
}
