//! Pure-Rust Electron ASAR archive reader, unpacker, packer, and bootstrapper.
//!
//! Implements Chromium's 32-bit Pickle header layout + recursive JSON file index + 4 MB SHA-256 block integrity metadata.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

const INTEGRITY_BLOCK_SIZE: usize = 4 * 1024 * 1024; // 4 MiB per Electron ASAR spec

#[derive(Debug, Error)]
pub enum AsarError {
    #[error("I/O error accessing ASAR archive: {0}")]
    Io(#[from] std::io::Error),
    #[error("Malformed ASAR Chromium Pickle header: {0}")]
    InvalidPickleHeader(String),
    #[error("Malformed ASAR JSON index: {0}")]
    InvalidJsonHeader(#[from] serde_json::Error),
    #[error("Path `{0}` not found inside ASAR archive")]
    EntryNotFound(String),
    #[error("Entry `{0}` is a directory, not a regular file")]
    IsDirectory(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AsarIntegrity {
    pub algorithm: String,
    pub hash: String,
    #[serde(rename = "blockSize")]
    pub block_size: usize,
    pub blocks: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AsarNode {
    Directory {
        files: BTreeMap<String, AsarNode>,
    },
    File {
        size: u64,
        /// Offset relative to the end of the aligned header block, encoded as a decimal string per ASAR spec.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        offset: Option<String>,
        #[serde(default, skip_serializing_if = "is_false")]
        unpacked: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        integrity: Option<AsarIntegrity>,
    },
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AsarHeaderRoot {
    pub files: BTreeMap<String, AsarNode>,
}

/// Reader for Electron `.asar` archives.
pub struct AsarArchive {
    path: PathBuf,
    header: AsarHeaderRoot,
    payload_base_offset: u64,
}

impl AsarArchive {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, AsarError> {
        let path = path.as_ref().to_path_buf();
        let mut file = File::open(&path)?;

        let mut preamble = [0u8; 16];
        file.read_exact(&mut preamble)
            .map_err(|_| AsarError::InvalidPickleHeader("archive shorter than 16 bytes".into()))?;

        let size_pickle_len =
            u32::from_le_bytes([preamble[0], preamble[1], preamble[2], preamble[3]]);
        let header_total_size =
            u32::from_le_bytes([preamble[4], preamble[5], preamble[6], preamble[7]]);
        let _header_payload_size =
            u32::from_le_bytes([preamble[8], preamble[9], preamble[10], preamble[11]]);
        let json_str_len =
            u32::from_le_bytes([preamble[12], preamble[13], preamble[14], preamble[15]]) as usize;

        if size_pickle_len != 4 {
            return Err(AsarError::InvalidPickleHeader(format!(
                "expected outer pickle payload size 4, got {size_pickle_len}"
            )));
        }

        if json_str_len > 128 * 1024 * 1024 {
            return Err(AsarError::InvalidPickleHeader(format!(
                "unreasonable ASAR JSON header size {json_str_len}"
            )));
        }

        let mut json_bytes = vec![0u8; json_str_len];
        file.read_exact(&mut json_bytes)?;

        let header: AsarHeaderRoot = serde_json::from_slice(&json_bytes)?;
        let payload_base_offset = 8u64 + u64::from(header_total_size);

        Ok(Self {
            path,
            header,
            payload_base_offset,
        })
    }

    pub fn header(&self) -> &AsarHeaderRoot {
        &self.header
    }

    /// Lists all file paths inside the `.asar` archive using forward-slash relative paths.
    pub fn list_files(&self) -> Vec<String> {
        let mut out = Vec::new();
        collect_file_paths(&self.header.files, "", &mut out);
        out
    }

    /// Reads the raw bytes of a file inside the `.asar` archive (e.g. `"package.json"` or `"app/index.js"`).
    pub fn read_file(&self, relative_path: &str) -> Result<Vec<u8>, AsarError> {
        let normalized = relative_path.trim_matches(['/', '\\']).replace('\\', "/");
        let parts: Vec<&str> = normalized.split('/').filter(|s| !s.is_empty()).collect();
        if parts.is_empty() {
            return Err(AsarError::EntryNotFound(relative_path.to_string()));
        }

        let mut current_map = &self.header.files;
        for (idx, seg) in parts.iter().enumerate() {
            let node = current_map
                .get(*seg)
                .ok_or_else(|| AsarError::EntryNotFound(relative_path.to_string()))?;
            let is_last = idx + 1 == parts.len();

            match node {
                AsarNode::Directory { files } => {
                    if is_last {
                        return Err(AsarError::IsDirectory(relative_path.to_string()));
                    }
                    current_map = files;
                }
                AsarNode::File {
                    size,
                    offset,
                    unpacked,
                    ..
                } => {
                    if !is_last {
                        return Err(AsarError::EntryNotFound(relative_path.to_string()));
                    }
                    if *unpacked {
                        let unpacked_path =
                            PathBuf::from(format!("{}.unpacked", self.path.display()))
                                .join(&normalized);
                        return Ok(std::fs::read(unpacked_path)?);
                    }
                    let rel_offset: u64 =
                        offset.as_deref().unwrap_or("0").parse().map_err(|_| {
                            AsarError::InvalidPickleHeader("non-numeric file offset".into())
                        })?;

                    let mut file = File::open(&self.path)?;
                    file.seek(SeekFrom::Start(self.payload_base_offset + rel_offset))?;
                    let mut buf = vec![0u8; *size as usize];
                    file.read_exact(&mut buf)?;
                    return Ok(buf);
                }
            }
        }

        Err(AsarError::EntryNotFound(relative_path.to_string()))
    }

    /// Extracts all files in the `.asar` archive to `dest_dir`.
    pub fn extract_all(&self, dest_dir: impl AsRef<Path>) -> Result<usize, AsarError> {
        let dest = dest_dir.as_ref();
        std::fs::create_dir_all(dest)?;
        let files = self.list_files();
        for rel in &files {
            let bytes = self.read_file(rel)?;
            let out_path = dest.join(rel);
            if let Some(parent) = out_path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(out_path, bytes)?;
        }
        Ok(files.len())
    }
}

fn collect_file_paths(map: &BTreeMap<String, AsarNode>, prefix: &str, out: &mut Vec<String>) {
    for (name, node) in map {
        let full = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        match node {
            AsarNode::Directory { files } => collect_file_paths(files, &full, out),
            AsarNode::File { .. } => out.push(full),
        }
    }
}

/// Packs a filesystem directory into a spec-compliant Electron `.asar` archive with SHA-256 block integrity.
pub fn pack_directory_to_asar(
    src_dir: impl AsRef<Path>,
    out_asar: impl AsRef<Path>,
) -> Result<u64, AsarError> {
    let src = src_dir.as_ref();
    let mut payloads: Vec<PathBuf> = Vec::new();
    let mut current_offset = 0u64;

    let root_files = build_directory_tree(src, &mut payloads, &mut current_offset)?;
    let header_root = AsarHeaderRoot { files: root_files };
    let json_bytes = serde_json::to_vec(&header_root)?;

    let json_len = json_bytes.len();
    let aligned_json_len = (json_len + 3) & !3;
    let header_payload_size = (aligned_json_len + 4) as u32;
    let header_total_size = (aligned_json_len + 8) as u32;

    if let Some(parent) = out_asar.as_ref().parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut out = File::create(out_asar.as_ref())?;

    out.write_all(&4u32.to_le_bytes())?;
    out.write_all(&header_total_size.to_le_bytes())?;
    out.write_all(&header_payload_size.to_le_bytes())?;
    out.write_all(&(json_len as u32).to_le_bytes())?;
    out.write_all(&json_bytes)?;

    let padding = aligned_json_len - json_len;
    if padding > 0 {
        out.write_all(&vec![0u8; padding])?;
    }

    for file_path in &payloads {
        let mut f = File::open(file_path)?;
        std::io::copy(&mut f, &mut out)?;
    }
    out.flush()?;

    Ok(8 + u64::from(header_total_size) + current_offset)
}

fn build_directory_tree(
    dir: &Path,
    payloads: &mut Vec<PathBuf>,
    current_offset: &mut u64,
) -> Result<BTreeMap<String, AsarNode>, AsarError> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(|e| e.file_name());

    let mut map = BTreeMap::new();
    for entry in entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        let ty = entry.file_type()?;

        if ty.is_dir() {
            let children = build_directory_tree(&path, payloads, current_offset)?;
            map.insert(name, AsarNode::Directory { files: children });
        } else if ty.is_file() {
            let bytes = std::fs::read(&path)?;
            let size = bytes.len() as u64;
            let offset_str = current_offset.to_string();
            *current_offset += size;

            let integrity = compute_asar_integrity(&bytes);
            payloads.push(path);

            map.insert(
                name,
                AsarNode::File {
                    size,
                    offset: Some(offset_str),
                    unpacked: false,
                    integrity: Some(integrity),
                },
            );
        }
    }

    Ok(map)
}

fn compute_asar_integrity(bytes: &[u8]) -> AsarIntegrity {
    let mut full_hasher = Sha256::new();
    full_hasher.update(bytes);
    let full_hash = hex::encode(full_hasher.finalize());

    let blocks = if bytes.is_empty() {
        vec![hex::encode(Sha256::digest([]))]
    } else {
        bytes
            .chunks(INTEGRITY_BLOCK_SIZE)
            .map(|chunk| hex::encode(Sha256::digest(chunk)))
            .collect()
    };

    AsarIntegrity {
        algorithm: "SHA256".to_string(),
        hash: full_hash,
        block_size: INTEGRITY_BLOCK_SIZE,
        blocks,
    }
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn packs_reads_and_extracts_asar_roundtrip() {
        let dir = tempdir().unwrap();
        let src = dir.path().join("src_app");
        std::fs::create_dir_all(src.join("app")).unwrap();
        std::fs::write(
            src.join("package.json"),
            r#"{"name":"discord","main":"./app/index.js"}"#,
        )
        .unwrap();
        std::fs::write(src.join("app").join("index.js"), "console.log('boot');").unwrap();

        let asar_path = dir.path().join("app.asar");
        pack_directory_to_asar(&src, &asar_path).expect("pack asar");

        let archive = AsarArchive::open(&asar_path).expect("open asar");
        assert_eq!(archive.list_files(), vec!["app/index.js", "package.json"]);

        let pkg = String::from_utf8(archive.read_file("package.json").unwrap()).unwrap();
        assert!(pkg.contains(r#""name":"discord""#));

        let extracted = dir.path().join("extracted");
        let count = archive.extract_all(&extracted).expect("extract");
        assert_eq!(count, 2);
        assert_eq!(
            std::fs::read_to_string(extracted.join("app").join("index.js")).unwrap(),
            "console.log('boot');"
        );
    }
}
