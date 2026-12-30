use super::*;
use transfer::Change;

pub(super) fn files_panel(ui: &mut Ui<'_>, page: &Page) -> Option<Action> {
    let token = page.token;
    let mut choice = None;
    ui.row()
        .w_fill()
        .justify_between()
        .items_center()
        .children(|ui| {
            ui.heading(if page.complete {
                "Transfer complete"
            } else if page.import {
                "Import preview"
            } else if page.reply {
                "Export private reply"
            } else {
                "Workspace files"
            });
            if ui
                .button(if page.complete || page.error.is_some() {
                    "Back to sandboxes"
                } else {
                    "Cancel"
                })
                .outline()
                .clicked()
            {
                choice = Some(Action::Refresh)
            }
        });
    if let Some(error) = page.error {
        let hint = match error {
            Failure::Permission => "Access denied. Check folder permissions and try again.",
            Failure::Changed => "Source missing or changed during the scan. Review a fresh copy.",
            Failure::Rejected => {
                "Transfer refused. Check file types, access, reserved names and size limits."
            }
            Failure::Conflict => {
                "Target already exists. No files were overwritten. Use a new folder or workspace."
            }
            Failure::Expired => "The selection expired. Start a new preview.",
            Failure::Unavailable => {
                "Check the local engine and volume owner, then start a new preview."
            }
            Failure::DiskFull => {
                "Storage full. Free space on the destination, then review and retry."
            }
            Failure::UnknownOutcome => {
                "Publication unconfirmed. Inspect the destination before retrying."
            }
            Failure::Cancelled => "Transfer cancelled. No files were published.",
        };
        ui.text(hint);
        return choice;
    }
    let workspace = !page.import && !page.reply;
    let linux = if page.remote {
        "Remote Linux"
    } else {
        "Local Linux"
    };
    ui.row().w_fill().gap(12).items_center().children(|ui| {
        ui.text(if page.reply {
            "Private Mac history".into()
        } else if page.import {
            format!("{linux} · /workspace/project")
        } else {
            format!("{linux} · /workspace")
        })
        .font_semibold();
        ui.text(format!("Sandbox {:016x}", page.sandbox))
            .mono()
            .text_sm()
            .muted();
        if workspace && !page.complete && ui.button("Refresh files").small().outline().clicked() {
            choice = Some(Action::Files {
                op: Files::Refresh { token },
            });
        }
    });
    if let Some(change) = page.change {
        ui.text(match change {
            Change::Changed => "Files changed · Review the new snapshot",
            Change::Unchanged => "No changes detected in reviewed files",
            Change::Missing => "Selection missing · Review the new snapshot",
        })
        .text_sm()
        .font_semibold();
    }
    ui.row().w_fill().gap(12).items_center().children(|ui| {
        ui.text(if page.reply {
            "Reply text only"
        } else if page.import {
            "Project copy"
        } else if page.scoped {
            "Selected only"
        } else {
            "Whole workspace"
        })
        .font_semibold();
        let files = if page.files == 1 { "file" } else { "files" };
        let bytes = if page.bytes == 1 { "byte" } else { "bytes" };
        ui.text(format!(
            "{} {files}   /   {} {bytes}   /   {} skipped",
            page.files, page.bytes, page.skipped
        ))
        .mono()
        .text_sm();
        ui.text(format!(
            "{} {}",
            page.directories,
            if page.directories == 1 {
                "folder"
            } else {
                "folders"
            }
        ))
        .text_sm()
        .muted();
    });
    if page.reply {
        ui.text("Private Mac history · Reply text only · No prompt or workspace files")
            .text_sm()
            .muted();
    }
    if !page.folder.is_empty() {
        let path = if page.import {
            format!("Source on this Mac · {}", page.folder)
        } else {
            format!("This Mac · {}/{}", page.folder, page.target)
        };
        ui.text(path).w_fill().text_sm().mono();
    }
    if page.complete {
        return choice;
    }
    if page.conflict {
        ui.text("The destination exists. Keep it and export a separate copy.");
        ui.text(format!("New folder · {}-{:016x}", page.target, token))
            .mono()
            .text_sm();
        if ui.button("Save separate copy").primary().clicked() {
            choice = Some(Action::Files {
                op: Files::Commit {
                    token,
                    save_copy: true,
                },
            });
        }
        return choice;
    }

    ui.row().w_fill().gap(10).items_center().children(|ui| {
        if workspace
            && !page.scoped
            && page.selectable
            && page.folder.is_empty()
            && ui.button("Use selected only").outline().clicked()
        {
            choice = Some(Action::Files {
                op: Files::Narrow { token },
            });
        }
        if page.files + page.directories > 0 {
            let label = if page.import {
                "Confirm import"
            } else if page.folder.is_empty() {
                if workspace && !page.scoped {
                    "Export whole workspace…"
                } else {
                    "Choose destination"
                }
            } else if workspace && !page.scoped {
                "Confirm full export"
            } else {
                "Confirm export"
            };
            if ui.button(label).primary().clicked() {
                let op = if !page.import && page.folder.is_empty() {
                    Files::Destination { token }
                } else {
                    Files::Commit {
                        token,
                        save_copy: false,
                    }
                };
                choice = Some(Action::Files { op })
            }
        }
        ui.text(if page.import {
            "Copy only · No overwrite or execution"
        } else {
            "New folder on this Mac · Never overwrite"
        })
        .text_sm()
        .muted();
    });
    let browse = !page.reply && !page.scoped && (page.import || page.folder.is_empty());
    if browse {
        ui.row().w_fill().gap(10).items_center().children(|ui| {
            ui.text(if page.directory.is_empty() {
                "Root".into()
            } else {
                format!("./{}", page.directory)
            })
            .w_fill()
            .mono()
            .text_sm();
            if !page.directory.is_empty() && ui.button("Parent folder").small().outline().clicked()
            {
                choice = Some(Action::Files {
                    op: Files::Parent { token },
                });
            }
            if page.open && ui.button("Open folder").small().outline().clicked() {
                choice = Some(Action::Files {
                    op: Files::Enter { token },
                });
            }
        });
    }
    let preview_width = ui.window_size().0 - 44.0 - if browse { 368.0 } else { 0.0 };
    ui.row().w_fill().gap(14).items_stretch().children(|ui| {
        if browse {
            ui.column().w(354).gap(8).children(|ui| {
                if page.count == 0 {
                    ui.text("Empty folder").muted();
                }
                let start = page.index / transfer::PAGE * transfer::PAGE;
                for (n, name) in page.names.iter().enumerate() {
                    let index = start + n;
                    let button = ui.button(name).small().w_fill();
                    if (if index == page.index {
                        button.primary()
                    } else {
                        button.outline()
                    })
                    .clicked()
                    {
                        choice = Some(Action::Files {
                            op: Files::Select { token, index },
                        })
                    }
                }
                ui.row().gap(8).items_center().children(|ui| {
                    if start > 0 && ui.button("Previous").small().clicked() {
                        choice = Some(Action::Files {
                            op: Files::Select {
                                token,
                                index: start - 1,
                            },
                        })
                    }
                    if start + transfer::PAGE < page.count && ui.button("Next").small().clicked() {
                        choice = Some(Action::Files {
                            op: Files::Select {
                                token,
                                index: start + transfer::PAGE,
                            },
                        })
                    }
                    if page.count > transfer::PAGE {
                        ui.text(format!("{} / {}", page.index + 1, page.count))
                            .text_sm()
                            .muted();
                    }
                });
            });
        }
        if !page.selected.is_empty() || !page.text.is_empty() {
            ui.column()
                .w(preview_width)
                .p(14)
                .gap(6)
                .bg(Color::hex(0xffffff))
                .rounded(10)
                .children(|ui| {
                    ui.text("Plain text preview").font_semibold();
                    ui.text(&page.selected)
                        .w(preview_width - 28.)
                        .text_sm()
                        .muted();
                    ui.text(&page.text).w(preview_width - 28.).mono().text_sm();
                });
        }
    });
    choice
}
