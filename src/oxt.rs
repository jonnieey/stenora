//! Write out the standalone Stenora LibreOffice extension (`.oxt`).
//!
//! The extension lives inside the repository as `extension/stenora.oxt`:
//! it is the footswitch3 8.6.0 package rebranded to Stenora (identifier,
//! menu/toolbar names, script URLs and error messages) plus the three
//! Stenora macros from `extension/macros/` (`stenoraWriterMonitor`,
//! `stenoraSentenceSearch`, `stenoraStart`). `stenora generate-oxt`
//! simply copies that embedded package to the chosen output path, so a
//! user never needs the legacy installation (see `extension/README.md`
//! for what changed and what the provenance is).

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

/// The embedded standalone extension, written verbatim by `generate-oxt`.
pub const OXT_BYTES: &[u8] = include_bytes!("../extension/stenora.oxt");

/// Write the embedded standalone extension to `output`, overwriting it if
/// present. No base extension is needed.
pub fn generate_oxt(output: &Path) -> Result<(), OxtError> {
    fs::write(output, OXT_BYTES).map_err(|source| OxtError::Io {
        path: output.to_path_buf(),
        source,
    })?;
    Ok(())
}

/// A failure while generating an `.oxt`.
#[derive(Debug)]
pub enum OxtError {
    Io { path: PathBuf, source: std::io::Error },
}

impl fmt::Display for OxtError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => write!(f, "cannot write {}: {source}", path.display()),
        }
    }
}

impl std::error::Error for OxtError {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn writes_the_embedded_package() {
        let dir = tempfile::tempdir().expect("temp dir");
        let out = dir.path().join("stenora.oxt");
        generate_oxt(&out).expect("generate");
        let bytes = std::fs::read(&out).expect("read out");
        assert_eq!(bytes, OXT_BYTES);
        // A zip archive: starts with the local-file-header signature.
        assert_eq!(&bytes[0..4], b"PK\x03\x04");
        assert!(bytes.len() > 100_000);
    }

    #[test]
    fn missing_output_directory_is_an_error() {
        let dir = tempfile::tempdir().expect("temp dir");
        let out = dir.path().join("missing").join("stenora.oxt");
        assert!(matches!(generate_oxt(&out), Err(OxtError::Io { .. })));
    }

    #[test]
    fn embedded_package_carries_the_monitoring_macros() {
        // The standalone package must not lose the three Stenora macros.
        for name in [
            "macros/stenoraWriterMonitor.py",
            "macros/stenoraSentenceSearch.py",
            "macros/stenoraStart.py",
        ] {
            assert!(
                find_subslice(OXT_BYTES, name.as_bytes()).is_some(),
                "embedded package should contain {name}"
            );
        }
        assert!(find_subslice(OXT_BYTES, b"META-INF/manifest.xml").is_some());
        assert!(find_subslice(OXT_BYTES, b"description.xml").is_some());
    }

    fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        haystack
            .windows(needle.len())
            .position(|window| window == needle)
    }
}
