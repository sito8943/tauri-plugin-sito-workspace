use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use crate::models::{
  LineEnding, ListDirectoryRequest, ReadTextFileRequest, StatEntryRequest,
  TextDocumentSnapshot, WorkspaceEntry, WorkspaceEntryKind, WriteBinaryFileRequest,
  WriteTextFileRequest,
};
use crate::{Error, Result};

pub(crate) fn workspace_path(raw: String) -> Result<PathBuf> {
  if raw.trim().is_empty() {
    return Err(Error::invalid_path(raw));
  }
  Ok(PathBuf::from(raw))
}

fn modified_at_millis(metadata: &fs::Metadata) -> Option<u64> {
  metadata
    .modified()
    .ok()?
    .duration_since(UNIX_EPOCH)
    .ok()
    .map(|duration| duration.as_millis() as u64)
}

fn document_version(content: &[u8]) -> String {
  blake3::hash(content).to_hex().to_string()
}

fn entry_kind(metadata: &fs::Metadata) -> WorkspaceEntryKind {
  if metadata.is_dir() {
    WorkspaceEntryKind::Directory
  } else if metadata.is_file() {
    WorkspaceEntryKind::File
  } else {
    WorkspaceEntryKind::Other
  }
}

pub(crate) fn entry_from_path(path: &Path) -> Result<WorkspaceEntry> {
  let display_path = path.to_string_lossy().into_owned();
  let symlink_metadata =
    fs::symlink_metadata(path).map_err(|error| Error::from_io(&display_path, error))?;
  let is_symlink = symlink_metadata.file_type().is_symlink();
  let target_metadata = if is_symlink {
    fs::metadata(path).ok()
  } else {
    None
  };
  let metadata = target_metadata.as_ref().unwrap_or(&symlink_metadata);
  let name = path
    .file_name()
    .map(|value| value.to_string_lossy().into_owned())
    .unwrap_or_else(|| display_path.clone());

  Ok(WorkspaceEntry {
    path: display_path,
    name,
    kind: entry_kind(metadata),
    is_symlink,
    readonly: metadata.permissions().readonly(),
    size: metadata.len(),
    modified_at: modified_at_millis(metadata),
  })
}

pub fn list_directory(request: ListDirectoryRequest) -> Result<Vec<WorkspaceEntry>> {
  let path = workspace_path(request.path)?;
  let display_path = path.to_string_lossy().into_owned();
  let metadata =
    fs::metadata(&path).map_err(|error| Error::from_io(&display_path, error))?;
  if !metadata.is_dir() {
    return Err(Error::not_directory(display_path));
  }

  let directory =
    fs::read_dir(&path).map_err(|error| Error::from_io(&display_path, error))?;
  let mut entries = directory
    .map(|entry| {
      let entry = entry.map_err(|error| Error::from_io(&display_path, error))?;
      entry_from_path(&entry.path())
    })
    .collect::<Result<Vec<_>>>()?;

  entries.sort_by(|left, right| {
    let left_directory = left.kind == WorkspaceEntryKind::Directory;
    let right_directory = right.kind == WorkspaceEntryKind::Directory;
    right_directory
      .cmp(&left_directory)
      .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
  });

  Ok(entries)
}

pub fn stat_entry(request: StatEntryRequest) -> Result<WorkspaceEntry> {
  let path = workspace_path(request.path)?;
  entry_from_path(&path)
}

fn detect_line_ending(content: &str) -> LineEnding {
  let bytes = content.as_bytes();
  let mut saw_crlf = false;
  let mut saw_lf = false;

  for (index, byte) in bytes.iter().enumerate() {
    if *byte != b'\n' {
      continue;
    }
    if index > 0 && bytes[index - 1] == b'\r' {
      saw_crlf = true;
    } else {
      saw_lf = true;
    }
  }

  if saw_crlf && saw_lf {
    LineEnding::Mixed
  } else if saw_crlf {
    LineEnding::CrLf
  } else {
    LineEnding::Lf
  }
}

pub fn read_text_file(request: ReadTextFileRequest) -> Result<TextDocumentSnapshot> {
  let path = workspace_path(request.path)?;
  let display_path = path.to_string_lossy().into_owned();
  let metadata =
    fs::metadata(&path).map_err(|error| Error::from_io(&display_path, error))?;
  if metadata.is_dir() {
    return Err(Error::is_directory(display_path));
  }

  let bytes = fs::read(&path).map_err(|error| Error::from_io(&display_path, error))?;
  let version = document_version(&bytes);
  let content =
    String::from_utf8(bytes).map_err(|_| Error::unsupported_encoding(&display_path))?;

  Ok(TextDocumentSnapshot {
    path: display_path,
    line_ending: detect_line_ending(&content),
    content,
    version,
    encoding: "utf-8".to_string(),
    readonly: metadata.permissions().readonly(),
    size: metadata.len(),
  })
}

fn writable_file_metadata(path: &Path, display_path: &str) -> Result<fs::Metadata> {
  let symlink_metadata =
    fs::symlink_metadata(path).map_err(|error| Error::from_io(display_path, error))?;
  if symlink_metadata.file_type().is_symlink() {
    return Err(Error::symlink_not_writable(display_path));
  }

  let metadata = fs::metadata(path).map_err(|error| Error::from_io(display_path, error))?;
  if metadata.is_dir() {
    return Err(Error::is_directory(display_path));
  }
  if !metadata.is_file() {
    return Err(Error::not_file(display_path));
  }
  if metadata.permissions().readonly() {
    return Err(Error::read_only(display_path));
  }

  Ok(metadata)
}

fn ensure_version(path: &Path, display_path: &str, expected_version: &str) -> Result<fs::Metadata> {
  let metadata = writable_file_metadata(path, display_path)?;
  let content = fs::read(path).map_err(|error| Error::from_io(display_path, error))?;
  if document_version(&content) != expected_version {
    return Err(Error::version_conflict(display_path));
  }
  Ok(metadata)
}

#[cfg(unix)]
fn sync_parent_directory(parent: &Path, display_path: &str) -> Result<()> {
  fs::File::open(parent)
    .and_then(|directory| directory.sync_all())
    .map_err(|error| Error::from_io(display_path, error))
}

#[cfg(not(unix))]
fn sync_parent_directory(_parent: &Path, _display_path: &str) -> Result<()> {
  Ok(())
}

fn parent_directory(path: &Path) -> &Path {
  path
    .parent()
    .filter(|value| !value.as_os_str().is_empty())
    .unwrap_or_else(|| Path::new("."))
}

/// Writes `bytes` to a synced temporary file next to the destination.
fn stage_bytes(
  parent: &Path,
  display_path: &str,
  bytes: &[u8],
  permissions: Option<fs::Permissions>,
) -> Result<tempfile::NamedTempFile> {
  let mut temporary =
    tempfile::NamedTempFile::new_in(parent).map_err(|error| Error::from_io(display_path, error))?;
  if let Some(permissions) = permissions {
    temporary
      .as_file()
      .set_permissions(permissions)
      .map_err(|error| Error::from_io(display_path, error))?;
  }
  temporary
    .write_all(bytes)
    .map_err(|error| Error::from_io(display_path, error))?;
  temporary
    .as_file_mut()
    .sync_all()
    .map_err(|error| Error::from_io(display_path, error))?;
  Ok(temporary)
}

/// Atomically moves the staged file over `path`.
fn persist_staged(
  temporary: tempfile::NamedTempFile,
  path: &Path,
  display_path: &str,
) -> Result<()> {
  temporary
    .persist(path)
    .map_err(|error| Error::from_io(display_path, error.error))?;
  sync_parent_directory(parent_directory(path), display_path)
}

pub fn write_text_file(request: WriteTextFileRequest) -> Result<TextDocumentSnapshot> {
  let path = workspace_path(request.path)?;
  let display_path = path.to_string_lossy().into_owned();
  let metadata = ensure_version(&path, &display_path, &request.expected_version)?;
  let parent = parent_directory(&path);

  let temporary = stage_bytes(
    parent,
    &display_path,
    request.content.as_bytes(),
    Some(metadata.permissions()),
  )?;

  let latest_metadata = ensure_version(&path, &display_path, &request.expected_version)?;
  temporary
    .as_file()
    .set_permissions(latest_metadata.permissions())
    .map_err(|error| Error::from_io(&display_path, error))?;
  persist_staged(temporary, &path, &display_path)?;

  read_text_file(ReadTextFileRequest { path: display_path })
}

/// Creates or atomically overwrites a binary file, creating missing parent
/// directories. Refuses symbolic links, directories, read-only and non-regular
/// files; there is no version check.
pub fn write_binary_file(request: WriteBinaryFileRequest) -> Result<WorkspaceEntry> {
  let path = workspace_path(request.path)?;
  let display_path = path.to_string_lossy().into_owned();
  let permissions = match fs::symlink_metadata(&path) {
    Ok(_) => Some(writable_file_metadata(&path, &display_path)?.permissions()),
    Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
    Err(error) => return Err(Error::from_io(&display_path, error)),
  };
  let parent = parent_directory(&path);
  fs::create_dir_all(parent).map_err(|error| Error::from_io(&display_path, error))?;

  let temporary = stage_bytes(parent, &display_path, &request.contents, permissions)?;
  persist_staged(temporary, &path, &display_path)?;
  entry_from_path(&path)
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::ErrorCode;

  #[test]
  fn atomically_writes_when_the_version_matches() {
    let directory = tempfile::tempdir().expect("creates a temporary directory");
    let path = directory.path().join("document.txt");
    fs::write(&path, "before").expect("writes the fixture");

    let snapshot = read_text_file(ReadTextFileRequest {
      path: path.to_string_lossy().into_owned(),
    })
    .expect("reads the fixture");
    let saved = write_text_file(WriteTextFileRequest {
      path: path.to_string_lossy().into_owned(),
      content: "after".to_string(),
      expected_version: snapshot.version.clone(),
    })
    .expect("saves the matching version");

    assert_eq!(saved.content, "after");
    assert_ne!(saved.version, snapshot.version);
    assert_eq!(
      fs::read_to_string(path).expect("reads the saved file"),
      "after",
    );
  }

  #[test]
  fn rejects_an_external_change_without_overwriting_it() {
    let directory = tempfile::tempdir().expect("creates a temporary directory");
    let path = directory.path().join("document.txt");
    fs::write(&path, "before").expect("writes the fixture");

    let snapshot = read_text_file(ReadTextFileRequest {
      path: path.to_string_lossy().into_owned(),
    })
    .expect("reads the fixture");
    fs::write(&path, "external").expect("simulates an external edit");

    let error = write_text_file(WriteTextFileRequest {
      path: path.to_string_lossy().into_owned(),
      content: "editor draft".to_string(),
      expected_version: snapshot.version,
    })
    .expect_err("rejects a stale version");

    assert_eq!(error.code, ErrorCode::VersionConflict);
    assert_eq!(
      fs::read_to_string(path).expect("reads the external edit"),
      "external",
    );
  }

  #[test]
  fn writes_a_binary_file_creating_parents_and_overwriting() {
    let directory = tempfile::tempdir().expect("creates a temporary directory");
    let path = directory.path().join("pictures").join("enemy").join("rat.webp");
    let bytes = vec![0u8, 159, 146, 150, 255];

    let entry = write_binary_file(WriteBinaryFileRequest {
      path: path.to_string_lossy().into_owned(),
      contents: bytes.clone(),
    })
    .expect("creates the file and its parents");
    assert_eq!(entry.name, "rat.webp");
    assert_eq!(entry.size, 5);
    assert_eq!(fs::read(&path).expect("reads the file"), bytes);

    let entry = write_binary_file(WriteBinaryFileRequest {
      path: path.to_string_lossy().into_owned(),
      contents: vec![1, 2],
    })
    .expect("overwrites the file");
    assert_eq!(entry.size, 2);
    assert_eq!(fs::read(&path).expect("reads the file"), vec![1, 2]);
  }

  #[test]
  fn refuses_to_write_binary_over_a_directory_or_an_empty_path() {
    let directory = tempfile::tempdir().expect("creates a temporary directory");
    let error = write_binary_file(WriteBinaryFileRequest {
      path: directory.path().to_string_lossy().into_owned(),
      contents: vec![1],
    })
    .expect_err("refuses a directory");
    assert_eq!(error.code, ErrorCode::IsDirectory);

    let error = write_binary_file(WriteBinaryFileRequest {
      path: " ".to_string(),
      contents: vec![1],
    })
    .expect_err("refuses an empty path");
    assert_eq!(error.code, ErrorCode::InvalidPath);
  }

  #[cfg(unix)]
  #[test]
  fn refuses_to_write_binary_through_a_symlink() {
    let directory = tempfile::tempdir().expect("creates a temporary directory");
    let target = directory.path().join("target.bin");
    let link = directory.path().join("link.bin");
    fs::write(&target, "keep").expect("writes the target");
    std::os::unix::fs::symlink(&target, &link).expect("creates the link");

    let error = write_binary_file(WriteBinaryFileRequest {
      path: link.to_string_lossy().into_owned(),
      contents: vec![1],
    })
    .expect_err("refuses a symlink");
    assert_eq!(error.code, ErrorCode::SymlinkNotWritable);
    assert_eq!(fs::read_to_string(&target).expect("reads the target"), "keep");
  }
}
