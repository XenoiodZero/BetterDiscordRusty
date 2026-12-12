use memchr::memmem;
use object::{Object, ObjectSection};
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum SignatureError {
    #[error("Signature pattern cannot be empty")]
    EmptyPattern,
    #[error("Signature pattern must contain at least one concrete (non-wildcard) byte")]
    AllWildcards,
    #[error("Invalid hex byte `{0}` in signature pattern")]
    InvalidHexByte(String),
}

/// IDA/Ghidra-style byte signature (e.g., `"48 89 5C 24 ? 57 48 83 EC 20"`) with SIMD anchor acceleration.
#[derive(Debug, Clone)]
pub struct SignaturePattern {
    bytes: Vec<Option<u8>>,
    anchor_offset: usize,
    anchor_bytes: Vec<u8>,
}

impl SignaturePattern {
    pub fn parse(pattern: &str) -> Result<Self, SignatureError> {
        let mut bytes = Vec::new();
        for tok in pattern.split_whitespace() {
            if tok == "?" || tok == "??" {
                bytes.push(None);
            } else {
                let b = u8::from_str_radix(tok, 16)
                    .map_err(|_| SignatureError::InvalidHexByte(tok.to_string()))?;
                bytes.push(Some(b));
            }
        }

        if bytes.is_empty() {
            return Err(SignatureError::EmptyPattern);
        }

        // Find the longest contiguous run of concrete bytes to accelerate scanning via SIMD `memmem`
        let mut best_start = 0usize;
        let mut best_len = 0usize;
        let mut cur_start = 0usize;
        let mut cur_len = 0usize;

        for (idx, item) in bytes.iter().enumerate() {
            if item.is_some() {
                if cur_len == 0 {
                    cur_start = idx;
                }
                cur_len += 1;
                if cur_len > best_len {
                    best_len = cur_len;
                    best_start = cur_start;
                }
            } else {
                cur_len = 0;
            }
        }

        if best_len == 0 {
            return Err(SignatureError::AllWildcards);
        }

        let anchor_bytes: Vec<u8> = bytes[best_start..best_start + best_len]
            .iter()
            .map(|b| b.expect("anchor slice contains only concrete bytes"))
            .collect();

        Ok(Self {
            bytes,
            anchor_offset: best_start,
            anchor_bytes,
        })
    }

    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// Scans `haystack` using SIMD `memmem` on the longest concrete run, verifying wildcard masks around hits.
    pub fn find_first(&self, haystack: &[u8]) -> Option<usize> {
        if haystack.len() < self.bytes.len() {
            return None;
        }
        let finder = memmem::Finder::new(&self.anchor_bytes);
        let mut search_from = 0usize;

        while let Some(rel_anchor) = finder.find(&haystack[search_from..]) {
            let abs_anchor = search_from + rel_anchor;
            if abs_anchor >= self.anchor_offset {
                let candidate_start = abs_anchor - self.anchor_offset;
                if candidate_start + self.bytes.len() <= haystack.len()
                    && self.matches_at(&haystack[candidate_start..])
                {
                    return Some(candidate_start);
                }
            }
            search_from = abs_anchor + 1;
            if search_from >= haystack.len() {
                break;
            }
        }
        None
    }

    /// Finds all occurrences of this signature inside `haystack`.
    pub fn find_all(&self, haystack: &[u8]) -> Vec<usize> {
        let mut hits = Vec::new();
        if haystack.len() < self.bytes.len() {
            return hits;
        }
        let finder = memmem::Finder::new(&self.anchor_bytes);
        let mut search_from = 0usize;

        while let Some(rel_anchor) = finder.find(&haystack[search_from..]) {
            let abs_anchor = search_from + rel_anchor;
            if abs_anchor >= self.anchor_offset {
                let candidate_start = abs_anchor - self.anchor_offset;
                if candidate_start + self.bytes.len() <= haystack.len()
                    && self.matches_at(&haystack[candidate_start..])
                {
                    hits.push(candidate_start);
                }
            }
            search_from = abs_anchor + 1;
            if search_from >= haystack.len() {
                break;
            }
        }
        hits
    }

    #[inline]
    fn matches_at(&self, window: &[u8]) -> bool {
        for (i, expected) in self.bytes.iter().enumerate() {
            if let Some(b) = expected {
                if window[i] != *b {
                    return false;
                }
            }
        }
        true
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SectionScanHit {
    pub section_name: String,
    pub file_offset: usize,
    pub virtual_address: u64,
}

/// Scans code/rodata sections of a PE/Mach-O/ELF binary image (`Discord.exe` / Phoenix binary)
/// for a `SignaturePattern` without touching unmapped pages.
pub fn scan_object_sections(image_bytes: &[u8], sig: &SignaturePattern) -> Vec<SectionScanHit> {
    let mut hits = Vec::new();
    let Ok(obj) = object::File::parse(image_bytes) else {
        return hits;
    };

    for section in obj.sections() {
        let name = section.name().unwrap_or("<unnamed>");
        if !matches!(name, ".text" | "__text" | ".rdata" | "__rodata" | "__const") {
            continue;
        }
        let Ok(data) = section.data() else {
            continue;
        };
        let base_va = section.address();
        let file_base = section
            .file_range()
            .map(|(off, _)| off as usize)
            .unwrap_or(0);

        for rel in sig.find_all(data) {
            hits.push(SectionScanHit {
                section_name: name.to_string(),
                file_offset: file_base + rel,
                virtual_address: base_va + rel as u64,
            });
        }
    }
    hits
}

/// Builds a 14-byte x86_64 absolute indirect jump (`FF 25 00 00 00 00 <64-bit target_addr>`)
/// used for planning 64-bit inline detours across >2 GiB address ranges.
pub fn encode_x86_64_abs_jump(target_address: u64) -> [u8; 14] {
    let mut stub = [0u8; 14];
    stub[0] = 0xFF;
    stub[1] = 0x25;
    // RIP-relative displacement = 0 -> reads 8-byte target immediately following instruction
    stub[2..6].copy_from_slice(&0u32.to_le_bytes());
    stub[6..14].copy_from_slice(&target_address.to_le_bytes());
    stub
}
