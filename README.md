# `@sito/plugin-workspace`

Shared workspace primitives for Sito Tauri applications.

This repository publishes two coordinated artifacts:

- `tauri-plugin-sito-workspace`: the Rust/Tauri plugin;
- `@sito/plugin-workspace`: typed TypeScript guest bindings.

## Current scope

The workspace contract supports:

- list a directory;
- list every file under a root recursively, honoring `.gitignore`/`.ignore` (for quick open);
- search the text of every file under a root (literal or regex, optional case sensitivity), one result per matching line with UTF-16 match ranges;
- stat one filesystem entry;
- read a UTF-8 text document with version and line-ending metadata.
- atomically replace an existing UTF-8 text document when its content version still matches.
- create or overwrite a binary file (parent folders created, atomic, no version check);
- create a file or directory, rename/move an entry (never overwriting), move an entry to the trash;
- watch a root recursively and receive batched `sito-workspace://changed` events.

Filesystem work runs on Tauri's blocking pool. Errors cross the IPC boundary as structured
`{ code, message, path? }` payloads instead of UI text.

Writing is excluded from the default permission set. Consumers must explicitly grant
`sito-workspace:allow-write-text-file`. Writes reject version conflicts, symbolic links,
read-only files and non-regular files.

`sito-workspace:allow-write-binary-file` is also opt-in; bytes cross IPC as a number array.

Creating, renaming and trashing are excluded from the default permission set; grant
`sito-workspace:allow-create-file`, `allow-create-directory`, `allow-rename-entry` and
`allow-trash-entry` explicitly. Nothing deletes permanently.

Workspace-root permission scopes and remote resources are not implemented yet.
