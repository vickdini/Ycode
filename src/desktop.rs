use crate::{FlutterAction as Action, backend_error, flutter_command, flutter_root};
use eframe::egui::{self, Color32, RichText};
use plist::Value;
use std::{
    collections::{BTreeSet, VecDeque},
    fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
    sync::mpsc::{self, Receiver, SyncSender},
    thread,
    time::Duration,
};

fn project_values(source: &str, key: &str) -> BTreeSet<String> {
    source
        .lines()
        .filter_map(|line| {
            let (name, value) = line.trim().split_once('=')?;
            if name.trim() != key {
                return None;
            }
            let value = value.trim().strip_suffix(';')?.trim().trim_matches('"');
            (!value.is_empty()).then(|| value.to_owned())
        })
        .collect()
}

const SETUP_GUIDE: &str = "https://github.com/arxdeus/xcross#quick-start";
const INFO_PLIST: &str = "ios/Runner/Info.plist";
const RUNNER_PROJECT: &str = "ios/Runner.xcodeproj/project.pbxproj";
const LOG_LIMIT: usize = 1_000;

pub fn launch(path: Option<PathBuf>) -> Result<ExitCode, String> {
    eframe::run_native(
        "Ycode",
        eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_inner_size([1000.0, 720.0])
                .with_min_inner_size([570.0, 460.0]),
            ..Default::default()
        },
        Box::new(move |cc| {
            cc.egui_ctx.set_visuals(egui::Visuals::dark());
            cc.egui_ctx.style_mut(|style| {
                style.spacing.item_spacing = egui::vec2(10.0, 10.0);
                style.spacing.button_padding = egui::vec2(12.0, 6.0);
            });
            let mut app = Setup::default();
            if let Some(path) = path {
                app.open(&path);
            }
            Ok(Box::new(app))
        }),
    )
    .map(|()| ExitCode::SUCCESS)
    .map_err(|error| format!("Could not launch Ycode: {error}"))
}

struct Project {
    root: PathBuf,
    ios_folder: bool,
    runner: bool,
    bundle_ids: BTreeSet<String>,
    deployment_targets: BTreeSet<String>,
    plist: Result<(Vec<u8>, Value), String>,
}

impl Project {
    fn open(path: &Path) -> Result<Self, String> {
        let root = fs::canonicalize(path)
            .map_err(|error| format!("Could not open {}: {error}", path.display()))?;
        flutter_root(&root)?;
        let plist = fs::read(root.join(INFO_PLIST))
            .map_err(|error| format!("Could not read {INFO_PLIST}: {error}"))
            .and_then(|bytes| {
                let value = plist::from_bytes::<Value>(&bytes)
                    .map_err(|error| format!("Could not parse {INFO_PLIST}: {error}"))?;
                if value.as_dictionary().is_none() {
                    return Err(format!("{INFO_PLIST} must contain a dictionary."));
                }
                Ok((bytes, value))
            });
        let build_settings = fs::read_to_string(root.join(RUNNER_PROJECT)).unwrap_or_default();
        Ok(Self {
            bundle_ids: project_values(&build_settings, "PRODUCT_BUNDLE_IDENTIFIER"),
            deployment_targets: project_values(&build_settings, "IPHONEOS_DEPLOYMENT_TARGET"),
            ios_folder: root.join("ios").is_dir(),
            runner: root.join(RUNNER_PROJECT).is_file(),
            root,
            plist,
        })
    }

    fn setting(&self, key: &str) -> Option<&str> {
        self.plist
            .as_ref()
            .ok()?
            .1
            .as_dictionary()?
            .get(key)?
            .as_string()
    }

    fn save_name(&self, name: &str) -> Result<(), String> {
        let (original, plist) = self.plist.as_ref().map_err(Clone::clone)?;
        let path = self.root.join(INFO_PLIST);
        let parent = path
            .parent()
            .ok_or("Could not locate the Runner directory.")?;
        let canonical = fs::canonicalize(&path).map_err(|error| error.to_string())?;
        if canonical != path {
            return Err(format!(
                "Apply display name directly in {INFO_PLIST}; its path resolves through a symlink."
            ));
        }
        let mut value = plist.clone();
        value
            .as_dictionary_mut()
            .ok_or("Info.plist must contain a dictionary.")?
            .insert("CFBundleDisplayName".into(), Value::String(name.to_owned()));
        let mut temp =
            tempfile::NamedTempFile::new_in(parent).map_err(|error| error.to_string())?;
        let permissions = fs::metadata(&path)
            .map_err(|error| error.to_string())?
            .permissions();
        temp.as_file()
            .set_permissions(permissions)
            .map_err(|error| error.to_string())?;
        let serialized = if original.starts_with(b"bplist00") {
            value.to_writer_binary(&mut temp)
        } else {
            value.to_writer_xml(&mut temp)
        };
        serialized.map_err(|error| error.to_string())?;
        temp.flush().map_err(|error| error.to_string())?;
        if fs::read(&path).map_err(|error| error.to_string())? != *original {
            return Err(
                "Info.plist changed since it was loaded. Reload the project and try again.".into(),
            );
        }
        temp.persist(&path).map_err(|error| error.to_string())?;
        Ok(())
    }
}

enum Event {
    Line(String),
    Finished(bool, String),
}

#[derive(Default)]
struct Setup {
    path: String,
    project: Option<Project>,
    name: String,
    status: String,
    checked: bool,
    log: VecDeque<String>,
    job: Option<(Action, Receiver<Event>)>,
}

impl Setup {
    fn open(&mut self, path: &Path) {
        self.path = path.display().to_string();
        self.checked = false;
        self.log.clear();
        match Project::open(path) {
            Ok(project) => {
                self.name = project
                    .setting("CFBundleDisplayName")
                    .unwrap_or_default()
                    .to_owned();
                self.status.clear();
                self.project = Some(project);
            }
            Err(error) => {
                self.project = None;
                self.status = error;
            }
        }
    }

    fn save_name(&mut self) {
        let Some(project) = &self.project else { return };
        let root = project.root.clone();
        match project.save_name(self.name.trim()) {
            Ok(()) => match Project::open(&root) {
                Ok(project) => {
                    self.name = project
                        .setting("CFBundleDisplayName")
                        .unwrap_or_default()
                        .to_owned();
                    self.project = Some(project);
                    self.status = format!("Saved the display name in {INFO_PLIST}.");
                }
                Err(error) => {
                    self.project = None;
                    self.status = error;
                }
            },
            Err(error) => self.status = error,
        }
    }

    fn start(&mut self, action: Action) {
        let Some(project) = &self.project else { return };
        let root = project.root.clone();
        let (sender, receiver) = mpsc::sync_channel(200);
        self.log.clear();
        self.log
            .push_back(format!("> xcross {}", action.args().join(" ")));
        self.status = match action {
            Action::Check => "Checking the local iOS toolchain…",
            Action::Build => "Building the iOS IPA…",
        }
        .into();
        if action == Action::Check {
            self.checked = false;
        }
        self.job = Some((action, receiver));
        thread::spawn(move || run_job(&root, action, sender));
    }

    fn poll(&mut self) {
        let Some((action, events)) = &self.job else {
            return;
        };
        let action = *action;
        for event in events.try_iter().take(250) {
            match event {
                Event::Line(line) => {
                    if self.log.len() == LOG_LIMIT {
                        self.log.pop_front();
                    }
                    self.log.push_back(line);
                }
                Event::Finished(success, message) => {
                    if action == Action::Check {
                        self.checked = success;
                    }
                    self.status = message;
                    self.job = None;
                    return;
                }
            }
        }
    }
}

impl eframe::App for Setup {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll();
        if self.job.is_some() {
            ctx.request_repaint_after(Duration::from_millis(75));
        }
        if self.job.is_none()
            && let Some(path) = ctx.input(|input| {
                input
                    .raw
                    .dropped_files
                    .iter()
                    .find_map(|file| file.path.clone())
            })
        {
            self.open(&path);
        }

        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.set_max_width(970.0);
                ui.add_space(9.0);
                ui.label(RichText::new("Ycode").size(30.0).strong().color(Color32::from_rgb(120, 222, 191)));
                ui.horizontal_wrapped(|ui| {
                    ui.heading("Flutter iOS setup");
                    if ui.button("Open simulator demo").clicked() {
                        match std::env::current_exe().and_then(|exe| Command::new(exe).arg("preview").spawn()) {
                            Ok(mut process) => {
                                thread::spawn(move || { let _ = process.wait(); });
                            }
                            Err(error) => self.status = format!("Could not open simulator demo: {error}"),
                        }
                    }
                    if ui.button("Run iOS .app…").clicked()
                        && let Some(app_bundle) = rfd::FileDialog::new().pick_folder()
                    {
                        match std::env::current_exe()
                            .and_then(|exe| Command::new(exe).arg("preview").arg(&app_bundle).spawn())
                        {
                            Ok(mut process) => {
                                thread::spawn(move || { let _ = process.wait(); });
                            }
                            Err(error) => self.status = format!("Could not open simulator for {}: {error}", app_bundle.display()),
                        }
                    }
                });
                ui.separator();
                let idle = self.job.is_none();
                ui.add_enabled_ui(idle, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        let response = ui.add(egui::TextEdit::singleline(&mut self.path)
                            .hint_text("Flutter project folder")
                            .desired_width((ui.available_width() - 260.0).max(190.0)));
                        if ui.button("Open project").clicked()
                            || (response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)))
                        {
                            let path = PathBuf::from(self.path.trim());
                            self.open(&path);
                        }
                        if ui.button("Browse…").clicked()
                            && let Some(path) = rfd::FileDialog::new().pick_folder()
                        {
                            self.open(&path);
                        }
                    });
                });

                if let Some(project) = &self.project {
                    let mut save = false;
                    let mut start = None;
                    let name_changed = self.name.trim() != project.setting("CFBundleDisplayName").unwrap_or_default();
                    ui.group(|ui| {
                        ui.heading("iOS project");
                        ui.label(project.root.display().to_string());
                        if !project.ios_folder {
                            ui.label("The iOS platform folder is missing. Add the iOS platform in Flutter, then reopen the project.");
                        } else {
                            ui.label(if project.runner { "Runner project found" } else { "Runner project file is missing" });
                            if !project.bundle_ids.is_empty() {
                                ui.label(format!("Project bundle IDs: {}", project.bundle_ids.iter().cloned().collect::<Vec<_>>().join(", ")));
                            }
                            if !project.deployment_targets.is_empty() {
                                ui.label(format!("iOS deployment targets: {}", project.deployment_targets.iter().cloned().collect::<Vec<_>>().join(", ")));
                            }
                            match &project.plist {
                                Ok(_) => {
                                    let identifier = project.setting("CFBundleIdentifier");
                                    ui.label(match identifier {
                                        Some("$(PRODUCT_BUNDLE_IDENTIFIER)" | "${PRODUCT_BUNDLE_IDENTIFIER}") =>
                                            "Bundle ID: set in Runner build settings".into(),
                                        Some(value) => format!("Bundle ID: {value}"),
                                        None => "Bundle ID: missing from Info.plist".into(),
                                    });
                                    ui.horizontal_wrapped(|ui| {
                                        ui.label("Display name");
                                        ui.add_enabled(idle, egui::TextEdit::singleline(&mut self.name));
                                        save = ui.add_enabled(idle && name_changed && !self.name.trim().is_empty(),
                                            egui::Button::new("Save display name")).clicked();
                                    });
                                }
                                Err(error) => { ui.label(error); }
                            }
                        }
                    });
                    let built_sim_app = project
                        .root
                        .join("build")
                        .join("ios")
                        .join("iphonesimulator")
                        .join("Runner.app");
                    let mut run_sim_app = None;
                    ui.horizontal_wrapped(|ui| {
                        if ui.add_enabled(idle, egui::Button::new("Check toolchain")).clicked() {
                            start = Some(Action::Check);
                        }
                        if ui.add_enabled(idle && self.checked && project.runner && project.plist.is_ok() && !name_changed,
                            egui::Button::new("Build release IPA"))
                            .on_disabled_hover_text("Check the toolchain, save any display-name changes, and verify the Runner files.")
                            .clicked()
                        {
                            start = Some(Action::Build);
                        }
                        if built_sim_app.is_dir()
                            && ui.button("Run Runner.app in simulator").clicked()
                        {
                            run_sim_app = Some(built_sim_app);
                        }
                        ui.hyperlink_to("Toolchain setup guide", SETUP_GUIDE);
                    });
                    if save { self.save_name(); }
                    if let Some(action) = start { self.start(action); }
                    if let Some(app_bundle) = run_sim_app {
                        match std::env::current_exe()
                            .and_then(|exe| Command::new(exe).arg("preview").arg(&app_bundle).spawn())
                        {
                            Ok(mut process) => {
                                thread::spawn(move || { let _ = process.wait(); });
                            }
                            Err(error) => {
                                self.status = format!(
                                    "Could not open simulator for {}: {error}",
                                    app_bundle.display()
                                );
                            }
                        }
                    }
                } else if self.status.is_empty() {
                    ui.label("Browse to a folder containing pubspec.yaml or drop it here.");
                }

                if !self.status.is_empty() {
                    ui.label(&self.status);
                }
                if !self.log.is_empty() {
                    ui.separator();
                    ui.heading("Tool output");
                    egui::ScrollArea::both().id_salt("tool-output")
                        .max_height(340.0).stick_to_bottom(true)
                        .show(ui, |ui| ui.monospace(self.log.iter().cloned().collect::<Vec<_>>().join("\n")));
                }
            });
        });
    }
}

fn run_job(root: &Path, action: Action, sender: SyncSender<Event>) {
    let result = run_child(root, action, &sender);
    let (success, message) = match result {
        Ok(true) if action == Action::Check => (
            true,
            "Toolchain check completed. Review any warnings in the output.".into(),
        ),
        Ok(true) => (
            true,
            "Build completed. See the output for the IPA path and signing requirements.".into(),
        ),
        Ok(false) => (
            false,
            "xcross reported a failure. See the output for details.".into(),
        ),
        Err(error) => (false, error),
    };
    let _ = sender.send(Event::Finished(success, message));
}

fn run_child(root: &Path, action: Action, sender: &SyncSender<Event>) -> Result<bool, String> {
    let mut child = flutter_command(root, action)?
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| backend_error("xcross", error))?;
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    thread::scope(|scope| {
        scope.spawn(|| copy_lines(BufReader::new(stdout), sender));
        scope.spawn(|| copy_lines(BufReader::new(stderr), sender));
        child
            .wait()
            .map(|status| status.success())
            .map_err(|error| format!("Could not wait for xcross: {error}"))
    })
}

fn copy_lines(reader: impl BufRead, sender: &SyncSender<Event>) {
    for line in reader.split(b'\n').map_while(Result::ok) {
        let line = String::from_utf8_lossy(&line)
            .trim_end_matches('\r')
            .to_owned();
        if sender.send(Event::Line(line)).is_err() {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspects_and_edits_only_the_display_name_value() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("pubspec.yaml"), "name: demo_app").unwrap();
        let runner = root.join(RUNNER_PROJECT);
        fs::create_dir_all(runner.parent().unwrap()).unwrap();
        fs::write(
            &runner,
            "PRODUCT_BUNDLE_IDENTIFIER = org.example.demo;\nIPHONEOS_DEPLOYMENT_TARGET = 15.0;",
        )
        .unwrap();
        let info = root.join(INFO_PLIST);
        fs::create_dir_all(info.parent().unwrap()).unwrap();
        let mut values = plist::Dictionary::new();
        values.insert(
            "CFBundleDisplayName".into(),
            Value::String("Old Name".into()),
        );
        values.insert(
            "CFBundleIdentifier".into(),
            Value::String("$(PRODUCT_BUNDLE_IDENTIFIER)".into()),
        );
        Value::Dictionary(values).to_file_binary(&info).unwrap();
        let project = Project::open(root).unwrap();
        assert!(project.ios_folder && project.runner);
        assert!(project.bundle_ids.contains("org.example.demo"));
        assert!(project.deployment_targets.contains("15.0"));

        project.save_name("New Name").unwrap();

        let updated = Project::open(root).unwrap();
        assert_eq!(updated.setting("CFBundleDisplayName"), Some("New Name"));
        assert_eq!(
            updated.setting("CFBundleIdentifier"),
            Some("$(PRODUCT_BUNDLE_IDENTIFIER)")
        );
        assert!(fs::read(&info).unwrap().starts_with(b"bplist00"));
        assert!(
            project
                .save_name("Stale Name")
                .unwrap_err()
                .contains("changed since")
        );
        assert_eq!(
            Project::open(root).unwrap().setting("CFBundleDisplayName"),
            Some("New Name")
        );
    }

    #[test]
    fn opens_flutter_projects_without_ios_files() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("pubspec.yaml"), "name: demo_app").unwrap();
        let project = Project::open(dir.path()).unwrap();
        assert!(!project.ios_folder && !project.runner);
        assert!(project.plist.is_err());
    }
}
