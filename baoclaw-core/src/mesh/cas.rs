// Content-Addressed Storage (CAS) Protocol & Verifiable Streaming (Plan 23E)
use super::peers::MeshPeer;
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use thiserror::Error;

/// Chunk size for chunked streaming over mesh transport (256 KB).
pub const CAS_CHUNK_SIZE: usize = 256 * 1024;

#[derive(Error, Debug)]
pub enum CasError {
    #[error("Checksum mismatch: expected '{expected}', computed '{computed}'")]
    ChecksumMismatch { expected: String, computed: String },
    #[error("Unauthorized project access: peer is not allowed to access project '{0}'")]
    UnauthorizedProject(String),
    #[error("Artifact not found: '{0}'")]
    ArtifactNotFound(String),
    #[error("Invalid artifact URN: '{0}'")]
    InvalidUrn(String),
    #[error("IO error: {0}")]
    Io(#[from] io::Error),
    #[error("Base64 decode error: {0}")]
    Base64(#[from] base64::DecodeError),
    #[error("Serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
}

/// Request to fetch a deliverable artifact over the mesh.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct FetchArtifactRequest {
    pub urn: String,
    pub expected_sha256: String,
    #[serde(default)]
    pub start_offset: u64,
}

/// A discrete 256 KB chunk transmitted over logical stream 0x06.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ArtifactChunkFrame {
    pub urn: String,
    pub offset: u64,
    pub is_last: bool,
    pub data_base64: String,
}

/// Temporary staging receiver accumulating and hashing inbound artifact chunks.
pub struct CasStagingReceiver {
    urn: String,
    expected_sha256: String,
    temp_file_path: PathBuf,
    cache_dir: PathBuf,
    hasher: Sha256,
    file: Option<File>,
    committed: bool,
}

impl CasStagingReceiver {
    pub fn new(
        urn: impl Into<String>,
        expected_sha256: impl Into<String>,
        cache_dir: &Path,
    ) -> Result<Self, CasError> {
        fs::create_dir_all(cache_dir)?;
        let temp_file_path = cache_dir.join(format!(".tmp-{}", uuid::Uuid::new_v4()));
        let file = File::create(&temp_file_path)?;

        Ok(Self {
            urn: urn.into(),
            expected_sha256: expected_sha256.into().to_ascii_lowercase(),
            temp_file_path,
            cache_dir: cache_dir.to_path_buf(),
            hasher: Sha256::new(),
            file: Some(file),
            committed: false,
        })
    }

    pub fn urn(&self) -> &str {
        &self.urn
    }

    pub fn expected_sha256(&self) -> &str {
        &self.expected_sha256
    }

    /// Appends a chunk. If `is_last == true`, asserts SHA-256 and atomically commits to cache.
    pub fn write_chunk(&mut self, chunk: &ArtifactChunkFrame) -> Result<Option<PathBuf>, CasError> {
        let bytes = BASE64.decode(&chunk.data_base64)?;
        self.hasher.update(&bytes);

        if let Some(ref mut file) = self.file {
            file.write_all(&bytes)?;
        } else {
            return Err(CasError::Io(io::Error::other(
                "Staging file already closed",
            )));
        }

        if chunk.is_last {
            // Close file handle before rename
            if let Some(mut file) = self.file.take() {
                file.flush()?;
            }

            let computed = format!("{:x}", self.hasher.clone().finalize());
            if !computed.eq_ignore_ascii_case(&self.expected_sha256) {
                let _ = fs::remove_file(&self.temp_file_path);
                return Err(CasError::ChecksumMismatch {
                    expected: self.expected_sha256.clone(),
                    computed,
                });
            }

            let final_path = self.cache_dir.join(&self.expected_sha256);
            fs::rename(&self.temp_file_path, &final_path)?;
            self.committed = true;
            Ok(Some(final_path))
        } else {
            Ok(None)
        }
    }
}

impl Drop for CasStagingReceiver {
    fn drop(&mut self) {
        if !self.committed && self.temp_file_path.exists() {
            let _ = fs::remove_file(&self.temp_file_path);
        }
    }
}

/// Content-Addressed Storage repository managing cached artifacts under `.baoclaw/cache/cas`.
#[derive(Clone, Debug)]
pub struct CasStore {
    cache_dir: PathBuf,
}

impl CasStore {
    /// Creates a CasStore using standard path `~/.baoclaw/cache/cas`.
    pub fn new_default() -> Self {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
        let cache_dir = PathBuf::from(home)
            .join(".baoclaw")
            .join("cache")
            .join("cas");
        Self { cache_dir }
    }

    /// Creates a CasStore in a custom path (for hermetic tests and multi-node sandboxes).
    pub fn new_in(cache_dir: impl Into<PathBuf>) -> Self {
        Self {
            cache_dir: cache_dir.into(),
        }
    }

    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    pub fn ensure_cache_dir(&self) -> Result<(), io::Error> {
        fs::create_dir_all(&self.cache_dir)
    }

    pub fn has_cached(&self, sha256: &str) -> bool {
        self.cache_dir.join(sha256.to_ascii_lowercase()).is_file()
    }

    pub fn get_cached_path(&self, sha256: &str) -> Option<PathBuf> {
        let p = self.cache_dir.join(sha256.to_ascii_lowercase());
        if p.is_file() {
            Some(p)
        } else {
            None
        }
    }

    /// Creates an active staging receiver for an inbound artifact transfer.
    pub fn create_receiver(
        &self,
        urn: &str,
        expected_sha256: &str,
    ) -> Result<CasStagingReceiver, CasError> {
        CasStagingReceiver::new(urn, expected_sha256, &self.cache_dir)
    }

    /// Reads a file into 256 KB chunk frames and calculates its full SHA-256 hash.
    pub fn read_file_to_chunks(
        file_path: &Path,
        urn: &str,
        start_offset: u64,
    ) -> Result<(Vec<ArtifactChunkFrame>, String), CasError> {
        let mut file = File::open(file_path)?;
        let mut hasher = Sha256::new();
        let mut full_buf = [0u8; CAS_CHUNK_SIZE];
        let mut total_bytes = 0u64;

        // Compute full hash first for validation
        loop {
            let n = file.read(&mut full_buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&full_buf[..n]);
            total_bytes += n as u64;
        }
        let full_sha256 = format!("{:x}", hasher.finalize());

        // Seek to start_offset for streaming
        file.seek(SeekFrom::Start(start_offset))?;
        let mut current_offset = start_offset;
        let mut chunks = Vec::new();

        if total_bytes <= start_offset {
            // Empty or already completed
            chunks.push(ArtifactChunkFrame {
                urn: urn.to_string(),
                offset: current_offset,
                is_last: true,
                data_base64: String::new(),
            });
            return Ok((chunks, full_sha256));
        }

        let mut read_buf = vec![0u8; CAS_CHUNK_SIZE];
        loop {
            let n = file.read(&mut read_buf)?;
            if n == 0 {
                break;
            }
            current_offset += n as u64;
            let is_last = current_offset >= total_bytes;
            chunks.push(ArtifactChunkFrame {
                urn: urn.to_string(),
                offset: current_offset - n as u64,
                is_last,
                data_base64: BASE64.encode(&read_buf[..n]),
            });
            if is_last {
                break;
            }
        }

        Ok((chunks, full_sha256))
    }

    /// Server-side artifact dispatch: verifies project permissions and reads deliverable chunks.
    pub fn serve_artifact_request<F>(
        &self,
        request: &FetchArtifactRequest,
        peer: &MeshPeer,
        resolve_file: F,
    ) -> Result<Vec<ArtifactChunkFrame>, CasError>
    where
        F: Fn(&str) -> Option<PathBuf>,
    {
        let project_slug = extract_project_slug_from_urn(&request.urn)?;
        if !peer.allows_project(&project_slug) {
            return Err(CasError::UnauthorizedProject(project_slug));
        }

        let file_path = self
            .get_cached_path(&request.expected_sha256)
            .or_else(|| resolve_file(&request.urn))
            .ok_or_else(|| CasError::ArtifactNotFound(request.urn.clone()))?;

        let (chunks, computed_hash) =
            Self::read_file_to_chunks(&file_path, &request.urn, request.start_offset)?;

        if !computed_hash.eq_ignore_ascii_case(&request.expected_sha256) {
            return Err(CasError::ChecksumMismatch {
                expected: request.expected_sha256.clone(),
                computed: computed_hash,
            });
        }

        Ok(chunks)
    }
}

/// Parses project slug from canonical URN: `urn:baoclaw:<category>:<project>:<id>`.
pub fn extract_project_slug_from_urn(urn: &str) -> Result<String, CasError> {
    let parts: Vec<&str> = urn.split(':').collect();
    if parts.len() >= 4 && parts[0] == "urn" && parts[1] == "baoclaw" {
        Ok(parts[3].to_string())
    } else {
        Err(CasError::InvalidUrn(urn.to_string()))
    }
}
