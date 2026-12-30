# Reviewed workspace transfers

The [local lifecycle build](local-runtime.md) supports copies between this
Mac and an owned offline Linux volume. The controller never mounts the Mac
project in the guest. Writable mounts would expose the original to edits.
A read-only mount with an overlay would keep the host tree visible during
the session and complicate recovery. Snapshots cost memory and copy time,
but the guest only receives the approved bytes.

## Copy during creation

Choose **Project copy** in **New sandbox**. To include ordinary hidden
entries, enable **Include dotfiles** under **Advanced** before selecting
**Choose folder**. Select a Mac directory in the system picker. The
controller scans the folder once under the same rules as an import.
Cancel the picker or the scan to leave both the source and engine alone.

Check the selected host and folder, counts, bytes and destination.
**Previous** and **Next** show each relative name, size or skip reason.
A leading ellipsis marks a shortened path. The view receives metadata
only. Use **Edit configuration** to discard the snapshot and choose again
if the selection is unclear. The review expires after three minutes.
**Create sandbox** creates new compute first and then publishes exactly
the reviewed bytes to `/workspace/project`. Later source edits are excluded.

A copy failure leaves the created sandbox visible under its original ID.
Check **Files & export** and the [transfer receipt](#recovery) before
retrying. Use **Import folder** on that sandbox only if the destination
is absent. A second creation is never required to recover an import.

## Import and inspect

1. Start the opt-in local build, create a sandbox and choose **Import folder**
   on its workspace. The Mac folder picker grants one directory to the
   controller. The view cannot supply a path. A stopped sandbox also accepts
   an import. A retained volume is read-only for transfers.
2. Check the sandbox ID and the **Local Linux** or **Remote Linux** label.
   `/workspace` belongs to that Linux target. The directory picker always
   runs on this Mac. Select a row and use **Open folder**, **Parent folder**,
   **Next** and **Previous** to browse three direct children at a time.
   Tab moves focus and Enter activates a button. Long labels show a suffix
   and a row number. Check the full, wrapping relative path in the preview.
   Empty folders, skipped entries and empty files have separate labels.
3. **Confirm import** publishes the reviewed snapshot under
   `/workspace/project`. Source edits made after preview are excluded.
   Start a new preview to include them. An existing project is preserved.
   Use a new sandbox for a different project.
4. Use **Files & export** to browse the volume root, including new files
   outside the imported project. After **Stop** or **Remove compute · Keep
   files**, reopen the same workspace ID to recover results. Permanent
   deletion destroys the volume and cannot be undone.

## Inspect changes

**Files** shows inert UTF-8 samples, limited to eight source lines and 320
bytes. The preview marks truncation, including when a large escaped reply
needs room for the selected path. A control-byte or NUL sample is marked
binary. Other invalid UTF-8 has an unknown-encoding notice. Transfer keeps
the approved original bytes. HTML and scripts stay plain text. The worker
never executes project hooks, extracts archives or sends files to a model.

Tasks can keep writing while you browse. The controller captures each
accepted entry in memory and checks for changes while reading. This does
not provide an atomic point-in-time view across a whole directory. Stop
writers first for a consistent build. **Refresh files** repeats the scan
with the same hidden-file choice. It compares the reviewed paths, accepted
bytes, executable flags and skip reasons. Timestamps alone and changes
inside skipped entries are invisible. The new review reports a change, no
observed change or a missing selection. It clears any previous export
scope, destination and conflict approval. A failed scan drops the old
review. A delayed reply cannot replace the current request.

## Export and cancellation

Select a row to preview it. Choose one of two scopes before confirming.

- **Use selected only** limits the export to that file or folder, including
  its descendants and the parent directories needed to keep relative paths.
  For example, exporting `project/out/report.txt` leaves its siblings behind.
  Use **Choose destination** and then **Confirm export**. To choose again,
  refresh or cancel the review.
- **Export whole workspace…** opens the picker for all accepted entries,
  including empty directories. Check the totals, Mac parent folder and
  proposed name, then use **Confirm full export**.

Both paths create a new `fencel-<sandbox-id>` folder with the reviewed
bytes. The separate **Export reply** flow only exposes that private reply.

A name collision never replaces earlier files. **Save separate copy** is
the explicit conflict option. It appends a unique suffix and keeps the old
directory as the backup. No in-place overwrite or merge is supported.
The completion page summarizes the count, bytes, exclusions and location.
The export does not include controller state, logs, stdout or stderr. Treat
all retrieved code as untrusted and review it before execution.

**Cancel** discards a preview. **Cancel transfer** is checked at progress
boundaries and before publication. An accepted cancellation leaves no
published files. A cancellation that arrives after the commit decision
cannot undo a completed rename. The worker does not publish a partial tree.
A preview expires after three minutes, on a different lifecycle action or
when the controller exits. Reopening never resubmits a transfer.

## File policy

| Input | Behavior |
| --- | --- |
| Regular file up to 2 MiB | Copy bytes and preserve the executable bit. Create private files with mode 0600 or 0700 and directories with mode 0700. Drop host identities, ACLs, extended attributes and setuid bits. |
| Larger file | Report as skipped. The total limit is 16 MiB of candidate file contents. |
| Hidden entries | Skip by default. Select **Include dotfiles · On** for one preview to include ordinary dotfiles. Protected names and key checks still apply. |
| Git and credentials | Exclude `.git`, Git credentials and configuration, `.env*`, SSH, cloud and model credential directories, common key names and extensions, macOS Keychain directories and databases, recognized private-key headers and recognizable Anthropic key material. A model key pattern in a filename rejects the scan before preview. Git remotes and history are excluded with Git metadata. These checks cannot recognize every secret in source files. |
| Dependencies and ignores | Skip `node_modules`. Optional root `.fencelignore` accepts up to 64 case-sensitive shell patterns against a basename or full relative path, one per line. It is limited to 8 KiB and 128 characters per pattern. Lines starting with `#` are comments. No inclusion overrides. The rules file itself is excluded. |
| Symlinks, hard-linked files, devices, sockets, FIFOs, cross-device descendants | Reject the transfer, including internal links. No symlink preservation. |
| Paths | Reject absolute record paths, empty components, dot segments, backslashes, colons, control characters, invalid UTF-8 and normalized case collisions. Unicode filenames are accepted. Maximum 384 UTF-8 bytes per relative path, 255 per component, 20 levels of directories and 2,048 visited entries including skips. A skipped subtree is one entry. |

The same [worker](../runtime/transfer.py) runs under isolated Python on
both sides. Local development needs `/usr/bin/python3` and the macOS
system folder picker. The worker is embedded into the controller at build
time. Its only transfer protocol is a bounded sequence of directory or
regular-file records. The helper container uses the selected image ID, no
network, a read-only root and the exact labeled volume. Export mounts the
volume read-only. A [verified SSH target](adr/0009-ssh-hosts.md)
uses the same copy protocol over the private engine connection. The source
picker always selects a Mac directory. Arbitrary remote paths are unsupported.

## Recovery

Each preview binds the target, resource, selection and immutable bytes.
The controller checks owner, engine identity, volume labels and review
token again on follow-up requests. It pins the Mac directory by open file
descriptor and checks device and inode on the worker side. The worker walks
relative to open directories, stages in a random private sibling, checks
the staged tree against the approved records and uses exclusive rename.

The private `~/.fencel-local/last-transfer.json` records the latest commit
attempt with opaque IDs, counts, generated destination and staging names
and outcome. The controller records the stage before starting the writer.
An interrupted worker can leave a private
`.fencel-stage-<sandbox-id>-<random>` directory. If the latest record says
pending or publication is unconfirmed, inspect its exact destination and
stage before another transfer replaces the receipt. Verify the parent,
owner, contents and absence of an active worker before removing a leftover.
Never clean by prefix. Uncertain ownership requires manual review.

For access errors check the selected folder's permissions. For missing or
changed entries wait for the writer to finish and start a fresh preview.
After disconnecting, reconnect to the same engine and inspect the receipt
before retrying. A failed export can be retried in a new folder without
modifying any previous result. Rolling back the app requires no workspace
migration. Keep exported folders and the original project intact.
The development build does not defend against a compromised host account
or Docker daemon. Production activation and OS isolation remain pending.

## Local verification

Run from the repository root. The live test uses the local engine and
verified dev image selected in the [launch instructions](local-runtime.md).

```sh
python3 -I -B -m unittest discover -s runtime
cargo test --offline --locked --workspace --all-features
cargo test --offline --locked --features local-runtime local::transfer::live -- --ignored --nocapture
cargo test --offline --locked --features local-runtime live_project_copy_through_wizard -- --ignored
```

The CPUI test replaces the native picker with a disposable directory grant.
It checks SHA-256 inside the container and after a selected-file export,
including a source edit after review, a skipped credential and an unexecuted
script. The offscreen tests cover keyboard navigation at 800 × 640, path
wrapping, stale replies, refresh, conflicts and rejected links.

A single warm local run on 2026-12-26 used an Apple M4, macOS 27.2.1,
Docker Engine 27.5.1 on Linux ARM64 and a debug controller. The sample was
the 42 tracked files of Fencel at d906c09 (435,985 bytes), materialized from
Git blobs into a disposable directory without Git metadata. Ordinary hidden
files were included. All 42 files matched byte for byte after export.

| Direction | Preview and grants | Write and verify | Total |
| --- | ---: | ---: | ---: |
| Mac to Linux | 287 ms | 297 ms | 584 ms |
| Linux to Mac | 421 ms | 196 ms | 617 ms |

These measurements include local engine checks and helper startup. They
exclude initial sandbox creation, human interaction and test cleanup.
Larger workloads and repeated samples are needed before defining targets.
