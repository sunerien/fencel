use cpui::{App, Color, IconName as Icon, Options, Theme, Ui};

#[cfg(test)]
mod tests;

fn theme() -> Theme {
    Theme::light()
        .with_accent(Color::hex(0x11695d))
        .with_font_size(15.)
}

fn main() -> Result<(), cpui::Error> {
    cpui::run(
        Options::new("Fencel • Interaction prototype")
            .size(1040, 720)
            .min_size(800, 640)
            .theme(theme()),
        Demo::default(),
    )
}

#[derive(Default, PartialEq, Copy, Clone)]
enum Page {
    #[default]
    Welcome,
    Empty,
    Configure,
    ProxyError,
    Preparing,
    Ready,
    Running,
    Offline,
    Stopped,
    Remove,
    Retained,
    Delete,
}

#[derive(Default, PartialEq, Copy, Clone)]
enum View {
    #[default]
    Desktop,
    Code,
    Api,
    Files,
}

#[derive(Default, PartialEq)]
enum Task {
    #[default]
    Idle,
    Active,
    Cancelled,
    Finished,
}

#[derive(Default)]
struct Demo {
    page: Page,
    view: View,
    template: usize,
    network: usize,
    resources: usize,
    project: usize,
    key: usize,
    input: bool,
    browser: bool,
    code: Task,
    api: Task,
    exporting: bool,
    exported: bool,
}

const PROJECTS: [&str; 2] = ["atlas-web", "orbit-docs"];
const NETWORKS: [&str; 2] = ["Studio proxy", "Direct"];
const TEMPLATES: [&str; 2] = ["Linux desktop · Node", "Linux desktop · Python"];
const LIMITS: [&str; 2] = ["2 CPU · 4 GB", "4 CPU · 8 GB"];

fn choice(ui: &mut Ui<'_>, label: &str, value: &mut usize, options: [&str; 2]) {
    ui.row()
        .w_fill()
        .items_center()
        .justify_between()
        .children(|ui| {
            ui.text(label).font_medium();
            ui.select(value, &[(0, options[0]), (1, options[1])])
                .aria_label(label)
                .w(264);
        });
}

impl App for Demo {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        ui.column().fill().children(|ui| {
            ui.row()
                .w_fill()
                .p(18)
                .items_center()
                .justify_between()
                .bg(Color::hex(0x122e32))
                .children(|ui| {
                    ui.row().items_center().gap(10).children(|ui| {
                        ui.icon(Icon::Layers)
                            .size(23)
                            .text_color(Color::hex(0x74e1c4));
                        ui.text("Fencel")
                            .text_size(21)
                            .font_bold()
                            .text_color(Color::hex(0xffffff));
                    });
                    ui.text("LOCAL   /   macOS")
                        .mono()
                        .text_sm()
                        .text_color(Color::hex(0xd1e4e2));
                    ui.text("PROTOTYPE  /  SIMULATED DATA")
                        .mono()
                        .text_sm()
                        .text_color(Color::hex(0xffda93));
                });
            ui.scroll().fill().children(|ui| {
                ui.column()
                    .w_fill()
                    .p(32)
                    .gap(16)
                    .children(|ui| self.content(ui));
            });
        });
    }
}

impl Demo {
    fn content(&mut self, ui: &mut Ui<'_>) {
        use Page::*;
        match self.page {
            Welcome | Empty => {
                let ready = self.page == Empty;
                ui.text("SANDBOXES   /   00").mono().muted();
                ui.text(if ready {
                    "Create your first sandbox"
                } else {
                    "Prepare your Mac"
                })
                .text_size(30)
                .font_bold();
                ui.text("Work on a project copy in a Linux desktop. Export only the changes you want to keep.").muted();
                ui.column()
                    .w_fill()
                    .p(24)
                    .gap(18)
                    .bordered()
                    .rounded(12)
                    .children(|ui| {
                        for (icon, title, detail) in [
                            (
                                Icon::Laptop,
                                "Execution host",
                                "This Mac  /  local container runtime",
                            ),
                            (
                                Icon::Monitor,
                                "Linux desktop",
                                "Embedded display  /  input by permission",
                            ),
                            (
                                Icon::Shield,
                                "Data access",
                                "No clipboard sharing, recording or host mounts",
                            ),
                        ] {
                            ui.row().w_fill().items_center().gap(14).children(|ui| {
                                ui.icon(icon).size(22).text_color(theme().accent);
                                ui.column().w_fill().gap(3).children(|ui| {
                                    ui.text(title).font_semibold();
                                    ui.text(detail).muted();
                                });
                                if ready {
                                    ui.badge("Ready").success();
                                } else {
                                    ui.badge("Unchecked");
                                }
                            });
                        }
                    });
                if ui
                    .button(if ready {
                        "New sandbox"
                    } else {
                        "Check environment"
                    })
                    .primary()
                    .icon_end(Icon::ArrowRight)
                    .clicked()
                {
                    self.page = if ready { Configure } else { Empty };
                }
                ui.text("This walkthrough never accesses Docker, project files or Claude.")
                    .text_sm()
                    .muted();
            }
            Configure => {
                ui.heading("New sandbox");
                ui.text("Copy into /workspace on this Mac. The original stays unchanged.")
                    .muted();
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .children(|ui| {
                        ui.text("Execution host").font_medium();
                        ui.radio(&mut (), (), "This Mac (local only)");
                    });
                choice(ui, "Project copy", &mut self.project, PROJECTS);
                choice(ui, "Template", &mut self.template, TEMPLATES);
                choice(ui, "Network", &mut self.network, NETWORKS);
                choice(
                    ui,
                    "API credential",
                    &mut self.key,
                    ["None", "Demo key · API only"],
                );
                choice(ui, "Resources", &mut self.resources, LIMITS);
                ui.text(
                    "Egress limited to approved endpoints. Claude Code uses a separate demo login.",
                )
                .text_sm()
                .muted();
                ui.row().gap(10).children(|ui| {
                    if ui.button("Create sandbox").primary().clicked() {
                        self.page = Preparing;
                    }
                    if self.network == 0 && ui.button("Simulate proxy failure").outline().clicked()
                    {
                        self.page = ProxyError;
                    }
                    if ui.button("Back").ghost().clicked() {
                        self.page = Empty;
                    }
                });
            }
            ProxyError => {
                ui.badge("Proxy 407").danger();
                ui.heading("Proxy authentication failed");
                ui.text("Policy not installed. Claude authentication not checked. No sandbox was created.");
                if ui.button("Fix and recheck").primary().clicked() {
                    self.page = Configure;
                }
            }
            Preparing => {
                ui.heading("Preparing sandbox");
                ui.progress(0.5).w_fill();
                ui.text(
                    "Image verified and project copied. Waiting for the simulated policy check.",
                );
                if ui.button("Finish setup").primary().clicked() {
                    self.page = Ready;
                }
                if ui.button("Cancel creation").outline().clicked() {
                    self.page = Configure;
                }
            }
            Ready => {
                ui.heading("Sandbox ready");
                ui.progress(1.).w_fill();
                for step in [
                    "Image verified",
                    "Project copied",
                    "Egress policy installed",
                    "Desktop ready",
                ] {
                    ui.row().gap(10).items_center().children(|ui| {
                        ui.icon(Icon::Check).text_color(theme().accent);
                        ui.text(step);
                    });
                }
                ui.text("Simulated stages complete. Claude authentication remains unchecked.")
                    .muted();
                if ui.button("Open desktop").primary().clicked() {
                    self.page = Running;
                }
            }
            Running => self.running(ui),
            Offline => {
                ui.badge("Offline · last known state").warning();
                ui.heading("Display disconnected");
                ui.text(
                    "Input released. Tasks stay with the sandbox. Reconnect to check their status.",
                );
                if ui.button("Reconnect").primary().clicked() {
                    self.page = Running;
                }
            }
            Stopped | Retained => {
                ui.heading(if self.page == Stopped {
                    "Stopped · workspace preserved"
                } else {
                    "Environment removed · files retained"
                });
                self.files(ui);
                if !self.exporting {
                    if self.page == Stopped {
                        if ui.button("Resume sandbox").primary().clicked() {
                            self.page = Running;
                        }
                        if ui.button("Remove environment").outline().clicked() {
                            self.page = Remove;
                        }
                    } else if ui.button("Delete workspace").outline().clicked() {
                        self.page = Delete;
                    }
                }
            }
            Remove | Delete => {
                let purge = self.page == Delete;
                ui.heading(if purge {
                    "Permanently delete this workspace?"
                } else {
                    "Remove the stopped environment?"
                });
                ui.text(format!("This Mac  /  {}", PROJECTS[self.project]))
                    .mono();
                let effect = if purge {
                    "All workspace changes will be lost forever. The source and exported copies stay intact."
                } else {
                    "Remove compute and temporary networking. Keep the workspace available for export."
                };
                ui.text(effect);
                if ui
                    .button(if purge {
                        "Keep files"
                    } else {
                        "Keep environment"
                    })
                    .outline()
                    .clicked()
                {
                    self.page = if purge { Retained } else { Stopped };
                }
                if ui
                    .button(if purge {
                        "Delete permanently"
                    } else {
                        "Confirm removal"
                    })
                    .danger()
                    .clicked()
                {
                    if purge {
                        *self = Self {
                            page: Empty,
                            ..Self::default()
                        };
                    } else {
                        self.page = Retained;
                    }
                }
            }
        }
    }

    fn running(&mut self, ui: &mut Ui<'_>) {
        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .children(|ui| {
                ui.heading(PROJECTS[self.project]);
                ui.badge("Running").success();
                if ui.button("Disconnect").outline().clicked() {
                    self.page = Page::Offline;
                    self.input = false;
                }
                if self.api == Task::Active || self.code == Task::Active {
                    ui.badge("End tasks before stopping").warning();
                } else if ui.button("Stop sandbox").outline().clicked() {
                    self.page = Page::Stopped;
                    self.input = false;
                    self.exporting = false;
                }
            });
        ui.text(format!(
            "{}    /    {}    /    {}",
            TEMPLATES[self.template], NETWORKS[self.network], LIMITS[self.resources]
        ))
        .muted();
        ui.row().gap(8).children(|ui| {
            for (view, label, icon) in [
                (View::Desktop, "Desktop", Icon::Monitor),
                (View::Code, "Claude Code", Icon::Terminal),
                (View::Api, "API session", Icon::MessageSquare),
                (View::Files, "Files", Icon::Folder),
            ] {
                let btn = ui.button(label).icon(icon);
                if (if self.view == view {
                    btn.primary()
                } else {
                    btn.ghost()
                })
                .clicked()
                {
                    self.view = view;
                    self.input = false;
                    self.exporting = false;
                }
            }
        });
        match self.view {
            View::Desktop => self.desktop(ui),
            View::Files => self.files(ui),
            View::Api if self.key == 0 => {
                ui.heading("API credential required");
                ui.text("Choose a scoped reference. No key value or project content is read.");
                if ui.button("Select demo key").primary().clicked() {
                    self.key = 1;
                }
            }
            View::Api => session(ui, &mut self.api, true),
            View::Code => session(ui, &mut self.code, false),
        }
    }

    fn desktop(&mut self, ui: &mut Ui<'_>) {
        ui.column()
            .w_fill()
            .p(24)
            .gap(20)
            .bg(Color::hex(0x204e55))
            .rounded(12)
            .children(|ui| {
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .children(|ui| {
                        ui.text("Linux  /  Desktop 1")
                            .font_medium()
                            .text_color(Color::hex(0xffffff));
                        if ui
                            .button(if self.input {
                                "Release input"
                            } else {
                                "Grant input"
                            })
                            .clicked()
                        {
                            self.input = !self.input;
                        }
                    });
                ui.row().gap(12).children(|ui| {
                    if ui
                        .button("Browser")
                        .icon(Icon::Globe)
                        .disabled(!self.input)
                        .clicked()
                    {
                        self.browser = true;
                    }
                    if ui
                        .button("Editor")
                        .icon(Icon::Code)
                        .disabled(!self.input)
                        .clicked()
                    {
                        self.browser = false;
                    }
                });
                ui.column()
                    .w_fill()
                    .p(20)
                    .gap(14)
                    .rounded(8)
                    .bg(Color::hex(0xffffff))
                    .children(|ui| {
                        ui.text(if self.browser {
                            "Browser   /   localhost:8080"
                        } else {
                            "Editor   /   /workspace/index.html"
                        })
                        .muted();
                        if self.browser {
                            ui.heading("Welcome to Fencel");
                        } else {
                            ui.text("<h1>Welcome to Fencel</h1>").mono();
                        }
                        ui.badge(if self.input {
                            "Demo input enabled"
                        } else {
                            "View only"
                        });
                    });
            });
        ui.text("Simulated windows only. Clipboard, file sharing and recording are off.")
            .muted();
    }

    fn files(&mut self, ui: &mut Ui<'_>) {
        ui.text(format!("{}   /   index.html    +1", PROJECTS[self.project]))
            .mono();
        if self.exporting {
            ui.heading("Export preview");
            ui.text("One file to Downloads / Sandbox copy. Stop on name conflicts.");
            if ui.button("Export copy").primary().clicked() {
                self.exported = true;
                self.exporting = false;
            }
            if ui.button("Back").outline().clicked() {
                self.exporting = false;
            }
        } else {
            ui.text("<h1>Welcome to Fencel</h1>").mono();
            if self.exported {
                ui.badge("Simulated export complete").success();
            }
            if ui.button("Preview export").primary().clicked() {
                self.exporting = true;
            }
        }
    }
}

fn session(ui: &mut Ui<'_>, task: &mut Task, api: bool) {
    ui.heading(if api {
        "Claude API · Demo key"
    } else {
        "Claude Code · Demo login"
    });
    ui.text(if api {
        "Message only · no files attached. Real requests may incur charges."
    } else {
        "Simulated terminal in /workspace. Leaving this view detaches."
    })
    .muted();
    ui.text(if api {
        "Summarize the project layout."
    } else {
        "$ claude \"Review index.html\""
    })
    .mono();
    if *task == Task::Active {
        ui.text("Reviewing the project…").mono();
        if ui.button("Cancel task").outline().clicked() {
            *task = Task::Cancelled;
        }
        if ui.button("Finish demo").primary().clicked() {
            *task = Task::Finished;
        }
    } else {
        if *task == Task::Cancelled {
            ui.badge("Cancelled · incomplete").warning();
            ui.text("Reviewing the project…");
        }
        if *task == Task::Finished {
            ui.text("Demo complete · one HTML page.");
        }
        if ui
            .button(if api {
                "Send demo message"
            } else {
                "Start demo task"
            })
            .primary()
            .clicked()
        {
            *task = Task::Active;
        }
    }
}
