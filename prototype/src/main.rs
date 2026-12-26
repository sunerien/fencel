use cpui::i18n::{self, Message, Translations};
use cpui::{App, Color, IconName as Icon, Locale, Options, Theme, Ui, t};
use std::fmt::Display;

#[cfg(test)]
mod tests;

fn theme() -> Theme {
    Theme::light()
        .with_accent(Color::hex(0x11695d))
        .with_font_size(15.)
}

fn translations() -> Translations {
    Translations::new()
        .add("en-US", include_str!("../locales/en-US.ftl"))
        .add("zh-CN", include_str!("../locales/zh-CN.ftl"))
}

fn initialize_language() {
    translations().install();
    i18n::set_language("en-US");
}

fn main() -> Result<(), cpui::Error> {
    initialize_language();
    cpui::run(
        Options::new(t!("window-title").to_string())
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
const LIMITS: [&str; 2] = ["2 CPU · 4 GB", "4 CPU · 8 GB"];

fn networks() -> [Message<'static>; 2] {
    [t!("studio-proxy"), t!("direct")]
}

fn templates() -> [Message<'static>; 2] {
    [t!("node-desktop"), t!("python-desktop")]
}

fn choice(
    ui: &mut Ui<'_>,
    label: Message<'_>,
    value: &mut usize,
    [first, second]: [impl Display; 2],
) {
    ui.row()
        .w_fill()
        .items_center()
        .justify_between()
        .children(|ui| {
            ui.text(&label).font_medium();
            ui.select(value, &[(0, first), (1, second)])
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
                    ui.text(t!("local-host"))
                        .mono()
                        .text_sm()
                        .text_color(Color::hex(0xd1e4e2));
                    ui.text(t!("prototype-label"))
                        .mono()
                        .text_sm()
                        .text_color(Color::hex(0xffda93));
                    if ui
                        .button(t!("switch-language"))
                        .icon(Icon::Globe)
                        .small()
                        .clicked()
                    {
                        let next = if ui.locale() == Locale::zh_cn() {
                            "en-US"
                        } else {
                            "zh-CN"
                        };
                        ui.set_language(next);
                        ui.set_title(t!("window-title"));
                    }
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
                ui.text(t!("sandbox-count")).mono().muted();
                ui.text(if ready {
                    t!("first-sandbox")
                } else {
                    t!("prepare-mac")
                })
                .text_size(30)
                .font_bold();
                ui.text(t!("welcome-detail")).muted();
                ui.column()
                    .w_fill()
                    .p(24)
                    .gap(18)
                    .bordered()
                    .rounded(12)
                    .children(|ui| {
                        for (icon, title, detail) in [
                            (Icon::Laptop, t!("execution-host"), t!("host-detail")),
                            (Icon::Monitor, t!("linux-desktop"), t!("desktop-detail")),
                            (Icon::Shield, t!("data-access"), t!("access-detail")),
                        ] {
                            ui.row().w_fill().items_center().gap(14).children(|ui| {
                                ui.icon(icon).size(22).text_color(theme().accent);
                                ui.column().w_fill().gap(3).children(|ui| {
                                    ui.text(title).font_semibold();
                                    ui.text(detail).muted();
                                });
                                if ready {
                                    ui.badge(t!("ready")).success();
                                } else {
                                    ui.badge(t!("unchecked"));
                                }
                            });
                        }
                    });
                if ui
                    .button(if ready {
                        t!("new-sandbox")
                    } else {
                        t!("check-environment")
                    })
                    .primary()
                    .icon_end(Icon::ArrowRight)
                    .clicked()
                {
                    self.page = if ready { Configure } else { Empty };
                }
                ui.text(t!("simulation-notice")).text_sm().muted();
            }
            Configure => {
                ui.heading(t!("new-sandbox"));
                ui.text(t!("copy-detail")).muted();
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .children(|ui| {
                        ui.text(t!("execution-host")).font_medium();
                        ui.radio(&mut (), (), t!("this-mac"));
                    });
                choice(ui, t!("project-copy"), &mut self.project, PROJECTS);
                choice(ui, t!("template"), &mut self.template, templates());
                choice(ui, t!("network"), &mut self.network, networks());
                choice(
                    ui,
                    t!("api-credential"),
                    &mut self.key,
                    [t!("no-credential"), t!("demo-key")],
                );
                choice(ui, t!("resources"), &mut self.resources, LIMITS);
                ui.text(t!("egress-detail")).text_sm().muted();
                ui.row().gap(10).children(|ui| {
                    if ui.button(t!("create-sandbox")).primary().clicked() {
                        self.page = Preparing;
                    }
                    if self.network == 0
                        && ui.button(t!("simulate-proxy-failure")).outline().clicked()
                    {
                        self.page = ProxyError;
                    }
                    if ui.button(t!("back")).ghost().clicked() {
                        self.page = Empty;
                    }
                });
            }
            ProxyError => {
                ui.badge(t!("proxy-status")).danger();
                ui.heading(t!("proxy-error"));
                ui.text(t!("proxy-error-detail"));
                if ui.button(t!("fix-and-recheck")).primary().clicked() {
                    self.page = Configure;
                }
            }
            Preparing => {
                ui.heading(t!("preparing"));
                ui.progress(0.5).w_fill();
                ui.text(t!("preparing-detail"));
                if ui.button(t!("finish-setup")).primary().clicked() {
                    self.page = Ready;
                }
                if ui.button(t!("cancel-creation")).outline().clicked() {
                    self.page = Configure;
                }
            }
            Ready => {
                ui.heading(t!("sandbox-ready"));
                ui.progress(1.).w_fill();
                for step in [
                    t!("image-verified"),
                    t!("project-copied"),
                    t!("policy-installed"),
                    t!("desktop-ready"),
                ] {
                    ui.row().gap(10).items_center().children(|ui| {
                        ui.icon(Icon::Check).text_color(theme().accent);
                        ui.text(step);
                    });
                }
                ui.text(t!("ready-detail")).muted();
                if ui.button(t!("open-desktop")).primary().clicked() {
                    self.page = Running;
                }
            }
            Running => self.running(ui),
            Offline => {
                ui.badge(t!("offline")).warning();
                ui.heading(t!("disconnected"));
                ui.text(t!("disconnected-detail"));
                if ui.button(t!("reconnect")).primary().clicked() {
                    self.page = Running;
                }
            }
            Stopped | Retained => {
                ui.heading(if self.page == Stopped {
                    t!("stopped")
                } else {
                    t!("retained")
                });
                self.files(ui);
                if !self.exporting {
                    if self.page == Stopped {
                        if ui.button(t!("resume-sandbox")).primary().clicked() {
                            self.page = Running;
                        }
                        if ui.button(t!("remove-environment")).outline().clicked() {
                            self.page = Remove;
                        }
                    } else if ui.button(t!("delete-workspace")).outline().clicked() {
                        self.page = Delete;
                    }
                }
            }
            Remove | Delete => {
                let purge = self.page == Delete;
                ui.heading(if purge {
                    t!("confirm-delete-title")
                } else {
                    t!("confirm-remove-title")
                });
                ui.text(t!("local-project", project = PROJECTS[self.project]))
                    .mono();
                let effect = if purge {
                    t!("delete-warning")
                } else {
                    t!("remove-detail")
                };
                ui.text(effect);
                if ui
                    .button(if purge {
                        t!("keep-files")
                    } else {
                        t!("keep-environment")
                    })
                    .outline()
                    .clicked()
                {
                    self.page = if purge { Retained } else { Stopped };
                }
                if ui
                    .button(if purge {
                        t!("delete-permanently")
                    } else {
                        t!("confirm-removal")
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
                ui.badge(t!("running")).success();
                if ui.button(t!("disconnect")).outline().clicked() {
                    self.page = Page::Offline;
                    self.input = false;
                }
                if self.api == Task::Active || self.code == Task::Active {
                    ui.badge(t!("end-tasks")).warning();
                } else if ui.button(t!("stop-sandbox")).outline().clicked() {
                    self.page = Page::Stopped;
                    self.input = false;
                    self.exporting = false;
                }
            });
        ui.text(format!(
            "{}    /    {}    /    {}",
            templates()[self.template],
            networks()[self.network],
            LIMITS[self.resources]
        ))
        .muted();
        ui.row().gap(8).children(|ui| {
            for (view, label, icon) in [
                (View::Desktop, t!("desktop"), Icon::Monitor),
                (View::Code, t!("claude-code"), Icon::Terminal),
                (View::Api, t!("api-session"), Icon::MessageSquare),
                (View::Files, t!("files"), Icon::Folder),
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
                ui.heading(t!("credential-required"));
                ui.text(t!("credential-detail"));
                if ui.button(t!("select-key")).primary().clicked() {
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
                        ui.text(t!("desktop-name"))
                            .font_medium()
                            .text_color(Color::hex(0xffffff));
                        if ui
                            .button(if self.input {
                                t!("release-input")
                            } else {
                                t!("grant-input")
                            })
                            .clicked()
                        {
                            self.input = !self.input;
                        }
                    });
                ui.row().gap(12).children(|ui| {
                    if ui
                        .button(t!("browser"))
                        .icon(Icon::Globe)
                        .disabled(!self.input)
                        .clicked()
                    {
                        self.browser = true;
                    }
                    if ui
                        .button(t!("editor"))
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
                            t!("browser-location")
                        } else {
                            t!("editor-location")
                        })
                        .muted();
                        if self.browser {
                            ui.heading("Welcome to Fencel");
                        } else {
                            ui.text("<h1>Welcome to Fencel</h1>").mono();
                        }
                        ui.badge(if self.input {
                            t!("input-enabled")
                        } else {
                            t!("view-only")
                        });
                    });
            });
        ui.text(t!("desktop-notice")).muted();
    }

    fn files(&mut self, ui: &mut Ui<'_>) {
        ui.text(format!("{}   /   index.html    +1", PROJECTS[self.project]))
            .mono();
        if self.exporting {
            ui.heading(t!("export-title"));
            ui.text(t!("export-detail"));
            if ui.button(t!("export-copy")).primary().clicked() {
                self.exported = true;
                self.exporting = false;
            }
            if ui.button(t!("back")).outline().clicked() {
                self.exporting = false;
            }
        } else {
            ui.text("<h1>Welcome to Fencel</h1>").mono();
            if self.exported {
                ui.badge(t!("export-complete")).success();
            }
            if ui.button(t!("preview-export")).primary().clicked() {
                self.exporting = true;
            }
        }
    }
}

fn session(ui: &mut Ui<'_>, task: &mut Task, api: bool) {
    ui.heading(if api {
        t!("api-title")
    } else {
        t!("code-title")
    });
    ui.text(if api {
        t!("api-notice")
    } else {
        t!("terminal-notice")
    })
    .muted();
    if api {
        ui.text(t!("sample-message")).mono();
    } else {
        ui.text("$ claude \"Review index.html\"").mono();
    }
    if *task == Task::Active {
        ui.text(t!("reviewing")).mono();
        if ui.button(t!("cancel-task")).outline().clicked() {
            *task = Task::Cancelled;
        }
        if ui.button(t!("finish-demo")).primary().clicked() {
            *task = Task::Finished;
        }
    } else {
        if *task == Task::Cancelled {
            ui.badge(t!("cancelled")).warning();
            ui.text(t!("reviewing"));
        }
        if *task == Task::Finished {
            ui.text(t!("demo-complete"));
        }
        if ui
            .button(if api {
                t!("send-message")
            } else {
                t!("start-task")
            })
            .primary()
            .clicked()
        {
            *task = Task::Active;
        }
    }
}
