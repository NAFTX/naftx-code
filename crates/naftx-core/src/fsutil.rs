//! Filesystem helpers: owner-only files and portable path normalization.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::{CoreError, Result};

/// Creates `dir` (and parents). On Unix the directory is restricted to its owner.
pub fn create_private_dir(dir: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir).map_err(CoreError::io(dir))
}

/// Atomically replaces `path` with `contents`.
///
/// On Unix the file is created with mode `0600`. On Windows it inherits the ACL
/// of its parent, which for the default location is the user's profile.
pub fn write_private(path: &Path, contents: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        create_private_dir(parent)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".{}.tmp", uuid::Uuid::new_v4().simple()));
    let tmp = PathBuf::from(tmp);

    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);

    let written = options
        .open(&tmp)
        .and_then(|mut file| file.write_all(contents).and_then(|()| file.sync_all()))
        .and_then(|()| fs::rename(&tmp, path));
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written.map_err(CoreError::io(path))
}

/// Resolves an existing directory to its canonical form.
///
/// Windows canonical paths carry a `\\?\` prefix that git and many child
/// processes reject, so it is removed from drive-letter paths.
pub fn canonical_dir(path: &Path) -> Result<PathBuf> {
    let canonical = fs::canonicalize(path).map_err(|err| {
        CoreError::Invalid(format!("cannot open directory {}: {err}", path.display()))
    })?;
    if !canonical.is_dir() {
        return Err(CoreError::Invalid(format!(
            "{} is not a directory",
            path.display()
        )));
    }
    Ok(strip_verbatim(canonical))
}

fn strip_verbatim(path: PathBuf) -> PathBuf {
    match path.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => PathBuf::from(rest),
        _ => path,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_private_replaces_contents_without_leftovers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("file");
        write_private(&path, b"one").unwrap();
        write_private(&path, b"two").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"two");
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    }

    #[test]
    fn strips_only_drive_letter_verbatim_prefixes() {
        assert_eq!(
            strip_verbatim(PathBuf::from(r"\\?\C:\work")),
            PathBuf::from(r"C:\work")
        );
        let unc = PathBuf::from(r"\\?\UNC\host\share");
        assert_eq!(strip_verbatim(unc.clone()), unc);
    }
}
