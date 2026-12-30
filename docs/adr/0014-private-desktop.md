# ADR 0014 — A local Linux desktop in a private CPUI window

Implements the [display](https://github.com/sunerien/fencel/issues/29),
[input](https://github.com/sunerien/fencel/issues/30) and
[data controls](https://github.com/sunerien/fencel/issues/31) from
[ADR 0001](0001-local-sandbox.md) and the [threat model](../security-v1.md).
Limited to a trusted user, Mac and local Linux ARM64 engine. Use disposable
projects. The prototype shows simulated windows.

## Operate and recover

1. Follow the [image checks](../../runtime/README.md) and
   [local launch guide](../local-runtime.md#launch). In **Diagnostics** verify the
   Desktop image on the selected engine. Choose **Desktop** and **Offline**
   for a first run. Review a project copy or an empty workspace before creation.
   The separate Assistant image remains necessary for Claude Code.
2. From **Overview** of a running Desktop sandbox choose **Open desktop**.
   Compare **This Mac** and the sandbox ID in the top bar. Only the bars
   outside the guest image are Fencel controls. Treat everything in the
   image, including apparent macOS prompts, as untrusted. The viewer opens
   read only. Its clock counts down from four minutes.
3. Click **Allow input** to control Linux for up to 60 seconds. To switch
   windows use **Alt+Tab**. **Guest Esc** sends Escape to Linux. Physical
   Esc or **Release input** releases local control. Changing the resolution
   also ends control. Grant it again only after checking the new view.
   Keyboard input uses CPUI's unmodified character and modifier events with
   US Shift punctuation, named navigation keys and F1–F12. The pointer maps
   to the painted image. Primary drag, secondary click and vertical wheel
   are available. Some macOS shortcuts stay local. Host IME commits, paste
   and dropped files are excluded. Use the main terminal or reviewed files
   for text that needs a host input method.
4. In the Linux tray use **Terminal**, **Browser** and **Files**. Dillo
   renders static HTML without JavaScript. Open `file:///workspace/` or run
   `python3 -m http.server 8000 --bind 127.0.0.1` from a guest terminal
   and visit `http://127.0.0.1:8000/`. That address belongs to this
   container. No page, URL, file association or drag launches a Mac app.
   Save results under `/workspace`. Use the main Fencel window's
   [reviewed transfer workflow](../workspace-transfers.md) for any copy.
5. **Detach**, closing the viewer or closing Fencel leaves guest processes
   subject to [time limits](0010-resource-limits.md). A complete key or
   pointer message counts as activity. Merely viewing the desktop does
   not. A five-minute idle limit and 15-minute absolute deadline apply.
   Save before either. Check remaining budgets under **Resources**.
   **Stop** ends all guest processes. Files in the workspace survive.
6. After disconnection, refresh **Overview** and explicitly open a fresh
   view. A healthy display retains its Linux windows. If X has exited, the
   next attachment can start a new session. Unsaved application state may
   be lost. A stale or unhealthy instance cannot receive input. Recover
   saved files from its workspace. If a view is already active, detach it
   before opening another one. No key sequence or click is retried.

## Transport and authority

The controller accepts a desktop request only over the same private, ordered
dashboard connection with a matching local target, journal generation and
event sequence. It checks the exact image, engine and endpoint identity,
owner labels, workspace, process start and running isolation policy. It
spawns a Fencel CPUI process with an inherited Unix stream. The view has
no engine credentials or daemon handle. There is no public listener, web
bridge or reusable connection string.

The controller issues a random 128-bit, single-use view ticket for 12 seconds.
Each request binds the user, local target, journal generation, sandbox ID,
instance nonce, random session and previous frame number. Input requires
redeeming a separate challenge. The resulting token is valid only for that
lease and ordered session. A single active controller attachment and a
per-display guest lock prevent takeover. Focus loss drops pending input,
releases the button and revokes control. A stalled viewer loses the stream.
Keys and modifiers are paired in each batch. A resize drops input and
rechecks the target before opening the new display channel. Switching
hosts or stopping compute revokes the attachment. Lost authority or a
protocol error closes the channel without mutating workspace history.

The controller uses a fixed non-TTY Docker exec as UID 10001. The relay
speaks to [Xvnc](https://tigervnc.org/doc/Xvnc.html) over a mode-0600
Unix socket under a private guest directory. TCP is disabled on the X and
RFB servers. RFB security type None is confined to that guest endpoint.
The Docker daemon, local account and same-UID guest programs remain trusted
within their respective domains. X authentication and the view lock do not
isolate guest applications from one another. They may inspect guest pixels
or interfere with guest input. No host directory or Docker socket is mounted.

Only [RFB 3.8](https://www.rfc-editor.org/rfc/rfc6143.html) raw RGB565
little-endian full refreshes are accepted. The guest draws the cursor.
The relay also validates client negotiation. The controller bounds the
server name to 256 bytes and discards it. It allows 1–256 nonempty,
in-bounds, disjoint rectangles covering exactly one preset, with a maximum
of 2,048,000 raw bytes. It rejects compressed data, resize notifications,
unsolicited records and unsupported encodings. Each output bitmap has
at most 4,096,000 RGBA bytes. A compromised guest can lie about the contents
of an otherwise valid frame. No displayed pixel proves application identity.

The viewer and controller exchange at most one outstanding request,
4 KiB of canonical metadata, 48 input events per batch and one exact-size
frame per reply. A slow reader cannot extend a read or write indefinitely
by trickling bytes. The viewer polls about every 115 ms when idle and
requests an update on input. It requires a full frame before displaying a
new session or size. A fresh connection starts without any cached pixels.

## Isolation and data handling

- Dillo runs without privileges under the same read-only root, CPU, PID,
  memory, capability and no-new-privileges policy as the terminal. A
  [second syscall filter](../../runtime/desktop.py) is required at launch.
  There is no separate browser security boundary inside the sandbox.
  The file helper uses guest loopback. Only loopback exists in this
  network namespace. Denied external access and a real local page are
  checked independently of the [controller gateway](0004-local-egress.md).
- Never deliver a Keychain item to this template, including for an
  [offline readiness check](0005-local-credentials.md). An XTerm can start
  commands outside the execution journal and outlive a disconnected
  viewer. Independent [API messages](0007-claude-messages.md) remain
  controller operations requiring their own profile and approval.
- Disable Xvnc selection synchronization in both directions. Reject
  clipboard and file records at the relay or decoder. Host drop paths,
  clipboard text and guest HTML are never converted to display commands.
  X selections remain inside Linux. No transfer or recording exception
  exists. Any future exception needs explicit scope, consent, expiry,
  revocation and retention rules.
- No Fencel recording, saved frame, key history, clipboard transcript or
  diagnostic payload. Core dumps are disabled by the local controller and
  the guest task. A user, OS, accessibility service, another process,
  screen-sharing tool or guest can capture content independently. CPUI
  may receive platform paste text locally. The view ignores it. Keep real
  credentials out of the display and out of test evidence.

## Evidence for installed acceptance

On 2026-12-30 an Apple M4, macOS 27.2.1, CPUI 0.1.3 and Kiri Docker
27.5.1 on Linux ARM64 ran the local profile with 1 CPU, 512 MiB and
64 tasks. The [catalog](../../runtime/templates.json) pins the measured
configuration. Its Trivy 0.77.0 scan with the 01:16 UTC database inventoried
146 Alpine packages and found no HIGH or CRITICAL vulnerabilities. Trivy
lacked Alpine 3.25 end-of-life metadata. Neither the scan nor the
[component inventory](../../runtime/desktop-notices.md) clears the image
for distribution. Keep the archive, matching receipt, scan, notices and
SBOM together. Check source availability and license obligations before
publishing anything.

Two local samples used 21 consecutive full-frame polls per size, with a
real terminal and browser. The second run overlapped other live Docker
checks. Values measure request through final byte in the client, including
controller validation, excluding CPUI paint, refresh cadence and monitor
latency. The memory peak is the cumulative guest cgroup high-water mark
at each size. These observations establish no latency guarantee.

| Size | First run median / p95 (ms) | Concurrent median / p95 (ms) | Peak across runs (MiB) |
| --- | --- | --- | --- |
| 1024×640 | 10.62 / 18.07 | 7.77 / 16.38 | 45.2 |
| 800×600 | 5.22 / 6.45 | 6.69 / 47.91 | 45.4 |
| 1280×800 | 10.78 / 20.04 | 14.69 / 87.76 | 49.2 |

Two fresh attachments took 505 and 520 ms from binding through the first
frame. The browser can appear later. The [image probe](../../runtime/check_desktop.py)
waits for its window title, checks the real X server, browser filter,
network namespace, synthetic selection canaries and reconnects. The
[CPUI test](../../src/local/desktop/viewer/tests.rs) drives real guest
windows in an 800×640 offscreen Mac client. It checks read-only operation,
window switching, typed output, pointer scaling, resize, simulated focus
loss, file and clipboard canaries, detach, reconnect and stop. It compares
pixels in memory. No frame is written. A separate
[transport drill](../../src/local/desktop/live.rs) terminates only the
disposable guest's X server, reconnects read only and verifies a saved file.
The [transfer tests](../../src/local/transfer.rs) exercise source copies,
cancellation, export conflicts and separate copies with this image.
Native installed focus and launch verification belong to #18.

To reproduce after reviewing the selected engine and installing the
exact image, use the [local environment](../local-runtime.md#launch).
The ignored tests create and remove only their own disposable workspaces.

```sh
python3 -I -B -m unittest discover -s runtime
cargo test --locked --all-features -p fencel desktop
cargo test --locked --all-features -p fencel desktop -- --ignored --test-threads=1 --nocapture
```

To roll back, first stop affected compute and export retained work while
the current client can still read the journal. Back up private state.
Older clients can reject the Desktop template even in a tombstone. Keep
the matching client and original engine for recovery. Never erase a
journal or prune volumes to work around a compatibility error.
