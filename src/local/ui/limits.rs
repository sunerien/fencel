use super::*;
use resources::{Op, Page};

pub(super) fn action(op: Op) -> Action {
    Action::Resources { op }
}

pub(super) fn panel(
    ui: &mut Ui<'_>,
    page: &Result<Page, Code>,
    age: Duration,
    alias: &str,
    pending: bool,
) -> Option<Action> {
    let scope = if alias.is_empty() { "Local" } else { alias };
    if pending {
        ui.heading("Checking the selected engine…");
        return None;
    }
    match page {
        Err(code) => {
            ui.heading("Resource state unavailable");
            ui.text(format!(
                "{scope}  ·  {code:?}  ·  Refresh before another review."
            ));
            ui.text("Check engine access, ownership and the selected container. Older tasks may lack live metrics.");
        }
        Ok(Page::Details { id, phase, sample }) => {
            ui.heading("Sandbox resources");
            ui.text(format!("{scope}   /   {id:016x}   /   {phase:?}"))
                .mono();
            ui.text("Configured   ·   1 CPU   ·   512 MiB RAM   ·   64 processes   ·   64 + 8 MiB tmpfs");
            ui.text("15 min lifetime   ·   5 min idle   ·   1–600 s per command   ·   16 KiB per output stream");
            ui.text("Workspace shares engine storage. No hard disk quota.")
                .font_medium();
            if let Some(s) = sample {
                if s.free < 16 << 20 {
                    ui.text("Less than 16 MiB free. Free space before importing.")
                        .font_medium();
                }
                if age >= Duration::from_secs(10) {
                    ui.text("Stale sample · Refresh to check remaining time.")
                        .font_medium();
                } else {
                    ui.text("Target snapshot · Times at last check").muted();
                }
                ui.text(format!(
                    "{} s remaining   ·   {} s idle budget   ·   {} commands   ·   {} API streams",
                    s.ttl,
                    s.idle,
                    s.jobs.len(),
                    s.streams
                ))
                .font_medium();
                ui.text(format!("Effective   ·   {} mCPU   ·   {} MiB RAM   ·   {} processes   ·   {} OOM kills",s.cpu_milli,s.memory>>20,s.pids,s.oom_kills));
                ui.text(format!("Temporary   ·   {} MiB /tmp   ·   {} MiB /run/claude   ·   {} MiB free on workspace filesystem",s.tmp>>20,s.claude>>20,s.free>>20));
                for job in &s.jobs {
                    ui.text(format!("Session {job:016x}")).mono().text_sm();
                }
                if ui.button("Refresh sample").outline().clicked() {
                    return Some(action(Op::Inspect { id: *id }));
                }
            } else {
                ui.text("Live measurements unavailable. Refresh the dashboard for current state.");
            }
        }
        Ok(Page::Preview {
            token,
            entries,
            excluded,
        }) => {
            ui.heading("Review compute cleanup");
            ui.text(format!(
                "{scope}   /   {} eligible   /   {excluded} excluded",
                entries.len()
            ))
            .font_medium();
            ui.text(
                "Only verified stopped compute or absent resources. All volumes and replies stay.",
            );
            ui.text(
                "Owner labels checked for existing objects   ·   Sandbox ID / state / container ID",
            )
            .muted();
            for (id, phase, cid) in entries {
                ui.text(format!("{id:016x}   /   {phase:?}   /   {cid}"))
                    .mono();
            }
            if !entries.is_empty() {
                ui.text("Review expires in 60 seconds. New activity or an ownership change blocks removal.");
                if ui.button("Confirm compute cleanup").primary().clicked() {
                    return Some(action(Op::Confirm { token: *token }));
                }
            }
        }
        Ok(Page::Finished { removed, failed }) => {
            ui.heading("Cleanup results");
            ui.text(format!(
                "{scope}   /   {removed} confirmed   /   {failed} skipped or unconfirmed"
            ));
            ui.text("Workspace files retained. Refresh to inspect each result and review any remaining compute.");
        }
    }
    ui.button("Back to sandboxes")
        .outline()
        .clicked()
        .then_some(Action::Refresh)
}
