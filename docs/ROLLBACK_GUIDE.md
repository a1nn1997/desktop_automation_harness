# Install and roll back (image validation IMG-02 and milestone 2)

> **Undo after a rollback:** undo snapshots written by this build name their file
> contents instead of containing them. An older `harness` does not list them, so
> `/rollback` there only offers snapshots it wrote itself. Conversations are not
> affected, and this build reads the snapshots of both.

The IMG-02 image-validation release adds the direct `image` decoder dependency
and `src/image_validation.rs`, but makes no required session-schema changes.
Older session files open in the new build; invalid image parts in restored or
imported sessions are omitted from provider requests with a text marker while
original session messages remain recoverable. Older binaries can still read
new session files (the schema is unchanged), but they do not have the IMG-02
integrity check and may forward truncated images again.

No global install was performed for IMG-02. Candidate binaries remain under
`target/release`; verify `scripts/release.sh check` before any future install.
Before installing, back up the existing binary with `scripts/release.sh install`
backup behavior or `cp -p ~/.local/bin/harness ...` and restore the backup with
`scripts/release.sh rollback` if needed. User sessions, settings, and the
previously installed `~/.local/bin/harness` were not modified.

If rolling back source while keeping the same `Cargo.lock`, note that the image
decoders (`image`, `gif`, `image-webp`, `color_quant`) are now direct
dependencies; a rollback to a build without them should restore the prior
`Cargo.toml`/`Cargo.lock` pair as well. CLI `-f` image attachments and document
render image attachments are validated by the same shared component; rolling
back removes that validation but does not alter stored sessions.

---

# Earlier guide (milestone 2)


```
scripts/release.sh check      # compare installed and tested builds, changes nothing
scripts/release.sh install    # verify hashes, back up, install, smoke test
scripts/release.sh rollback   # restore the latest backup
```
Older versions can open sessions written by this build. **Do not run two copies at once after going back to the version installed before 2026-12-20 evening** (`159dcdab…`): it overwrites the session file, so one of two simultaneous messages is never saved and cannot be recovered. `rollback/milestone-2/harness` does not have this problem.

Backups go to `~/.local/share/harness-backups`. Sessions and settings are not touched. The previous source and binaries are in `rollback/milestone-2/` with `SHA256SUMS`.

---

# Earlier guide

# Rollback: conversation memory release

There is no git repository. The previous source and binaries are in `rollback/` and match the tested baseline hashes.

```bash
mkdir /tmp/projs-before && tar xzf rollback/source-before-mem08.tgz -C /tmp/projs-before
sha256sum rollback/harness rollback/harness-ui
```

Sessions written by the new version open in the previous one; MEM-08 returns with it.

---

# Earlier phases

# Rollback Guide

## 1. Release binary rollback

The current production binary `~/.local/bin/harness` was never replaced. Before any future release install, back it up:

```bash
cp -p ~/.local/bin/harness ~/.local/bin/harness.pre-release.bak
sha256sum ~/.local/bin/harness ~/.local/bin/harness.pre-release.bak
```

If a future installed release must be rolled back, restore the backup and restart the app/terminal:

```bash
install -m 755 ~/.local/bin/harness.pre-release.bak ~/.local/bin/harness
```

Also restore any companion desktop files/launcher backups if the release changed them.

## 2. Configuration and data compatibility

- Invalid `permission_mode` values (empty/unknown) now fail startup; on rollback to an older binary such values may again be accepted, but **do not** weaken policy to make startup pass on the new binary — fix the config.
- Session JSON gained optional `usage` (`serde(default)`); old binaries reading newer session files ignore unknown field, newer binaries default missing usage to zero. Back up `<data_dir>/sessions/` before downgrade.
- Hooks: remove trust via `/hooks untrust` or delete `<data_dir>/hooks_trust.json`; project hook files remain inert if untrusted. Rolling back to a build without extended hooks may ignore extra event keys with diagnostics.
- Additive data artifacts that can be removed without touching sessions/settings if desired: `<data_dir>/audit.jsonl`, `<data_dir>/checkpoints/`, `<data_dir>/hooks_trust.json`.

## 3. File rollback inside product

- `/rollback --preview` shows restore/delete actions and conflicts.
- `/rollback` defaults to files only; conflicts and interrupted journals require `--force`. A recovery point checkpoint is created before files restore.
- `/rollback --conversation` or `/rollback --all` restores conversation (and files for `--all`); persisted session messages and usage are updated.
- Restore journal `<cp-id>.restore.json` indicates interrupted/partial restoration; inspect workspace and rerun with `--force` after review. External side effects outside workspace files or skipped snapshot entries (symlinks/heavy dirs/oversize) are not recoverable by checkpoints.

## 4. Source rollback

The workspace is not a Git repository, so no `git revert`/commit rollback exists. Restore source files from a pre-release archive/backup or initialize version control before future changes. Do not delete user data or production binaries while reverting source.
