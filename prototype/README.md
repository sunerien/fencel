# Fencel interaction prototype v1

This standalone [CPUI](https://github.com/DEEIX-AI/cpui) walkthrough
tests the [GUI proposal](../docs/gui-v1.md) on macOS. The entire session
lives in memory and resets when you quit. All hosts, credentials, files,
tasks, windows and checks are simulated. No Docker, display server, SSH,
terminal, model access, file transfers or charges are involved.

![Simulated Linux desktop with the browser selected](desktop.png)

## Run locally

With stable Rust and the macOS command line tools installed, run these
contributor commands from the repository root.

```sh
cd prototype
cargo run --locked
```

## Switch languages

The prototype starts in English. Use the globe button at the top right to
switch between English and Simplified Chinese. On the first screen, press
Tab followed by Enter to switch with the keyboard.

Switching updates the window title and interface in place. It preserves
your selections, desktop input grant, active tasks and pending confirmations.
Project names, paths, commands and file contents stay unchanged. The
language choice lasts until you quit.

To edit the interface text, update the matching messages in
[English](locales/en-US.ftl) and [Simplified Chinese](locales/zh-CN.ftl).
The catalogs are embedded at build time. Tests compare message IDs and
variables across both languages.

## Walkthrough

1. Choose **Check environment** and **New sandbox**. Inspect the local
   host, project copy, template, network, API credential and resource limits.
   Keep Studio proxy and no API key for the failure paths.
2. Choose **Simulate proxy failure**, inspect the 407 and use **Fix and
   recheck**. Create, cancel during preparation, then create again and
   choose **Finish setup** and **Open desktop**.
3. Verify view-only mode, grant input, switch between Browser and Editor,
   disconnect and reconnect. Input must require a fresh grant.
4. Start a Claude Code demo task. Switch views, return and cancel it.
   Select the scoped demo key in **API session**, send the sample message,
   disconnect, reconnect and cancel. Check the incomplete output.
5. In **Files**, preview and export the copy. Stop and remove the
   environment. Verify the retained workspace still offers export. Back
   out of permanent deletion, then confirm it and check the empty list.

## Verification record

On macOS 27.2.1 (arm64), Rust 1.100.1 and CPUI 0.1.3, the original five offscreen
tests exercised the flow above through CPUI controls, including Tab and
Enter on first launch. Reviewed rendered frames at 800 × 640 and
1040 × 720. The first pass exposed low contrast in the simulation label
and an immediate jump to completed preparation. The revised header uses
light text, and a separate preparation step allows cancellation before
the desktop becomes available.

This is an automated walkthrough. Maintainer usability review, native
window focus behavior, actual desktop input, persistent recovery, real
PTYs and isolation remain unverified. See the [CI workflow](../.github/workflows/ci.yml)
for repository checks. To repeat the macOS job from this directory, run

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build --locked
```
