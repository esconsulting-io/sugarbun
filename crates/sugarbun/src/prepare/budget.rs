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

/// Bound the wire allocation while serializing, including JSON escape
/// expansion. Never build an oversized intermediate Vec just to measure it.
pub(crate) fn encode(value: &impl serde::Serialize, cap: usize) -> io::Result<Vec<u8>> {
    struct Bounded {
        bytes: Vec<u8>,
        cap: usize,
    }
    impl io::Write for Bounded {
        fn write(&mut self, input: &[u8]) -> io::Result<usize> {
            let needed = self.bytes.len().saturating_add(input.len());
            check_size(needed, self.cap)?;
            if needed > self.bytes.capacity() {
                let capacity = needed
                    .max(self.bytes.capacity().saturating_mul(2))
                    .min(self.cap);
                self.bytes
                    .try_reserve_exact(capacity - self.bytes.len())
                    .map_err(io::Error::other)?;
            }
            self.bytes.extend_from_slice(input);
            Ok(input.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut out = Bounded {
        bytes: Vec::new(),
        cap,
    };
    serde_json::to_writer(&mut out, value).map_err(io::Error::other)?;
    Ok(out.bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn escape_expansion_is_stopped_at_the_wire_budget() {
        assert!(
            encode(&"\0".repeat(1024), 1024)
                .unwrap_err()
                .to_string()
                .contains("budget")
        );
        assert_eq!(encode(&"ok", 4).unwrap(), b"\"ok\"");
    }
}
