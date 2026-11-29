#![cfg_attr(windows, windows_subsystem = "windows")]

use eframe::egui;
use egui::{Color32, CornerRadius, FontId, Margin, Stroke, TextStyle, Vec2};
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;
use tera_launcher_core::{login, patch};

const ACCOUNT_URL: &str = "http://218.161.48.90:8090";
const HASHFILE_URL: &str = "http://218.161.48.90:8090/public/files/hash-file.json";

const BG: Color32 = Color32::from_rgb(0x0e, 0x0f, 0x11);
const PANEL: Color32 = Color32::from_rgb(0x16, 0x18, 0x1b);
const RAISED: Color32 = Color32::from_rgb(0x20, 0x23, 0x28);
const LINE: Color32 = Color32::from_rgb(0x2e, 0x32, 0x38);
const BONE: Color32 = Color32::from_rgb(0xe3, 0xe6, 0xec);
const DIM: Color32 = Color32::from_rgb(0x82, 0x8b, 0x96);
const ACCENT: Color32 = Color32::from_rgb(0xcf, 0x8a, 0x3c);
const ACCENT_HI: Color32 = Color32::from_rgb(0xe7, 0xa9, 0x58);
const GOOD: Color32 = Color32::from_rgb(0x6c, 0xc0, 0x6a);
const BAD: Color32 = Color32::from_rgb(0xc0, 0x50, 0x50);

struct Session {
    user_no: i64,
    auth_key: String,
}

struct Server {
    host: String,
    port: u16,
    name: String,
}

struct Progress {
    downloaded: u64,
    total: u64,
    files_done: usize,
    total_files: usize,
    current: String,
}

struct Shared {
    busy: bool,
    status: String,
    log: Vec<String>,
    progress: Option<Progress>,
    session: Option<Session>,
    server: Option<Server>,
}

impl Default for Shared {
    fn default() -> Self {
        Self {
            busy: false,
            status: "Not connected".into(),
            log: Vec::new(),
            progress: None,
            session: None,
            server: None,
        }
    }
}

struct View {
    busy: bool,
    status: String,
    logged_in: bool,
    server: Option<(String, String, u16)>,
    progress: Option<(u64, u64, usize, usize, String)>,
    log: Vec<String>,
}

struct App {
    account: String,
    password: String,
    game_root: String,
    language: String,
    threads: usize,
    shared: Arc<Mutex<Shared>>,
    sample: Option<(Instant, u64)>,
    speed: f64,
}

impl App {
    fn new(ctx: &egui::Context) -> Self {
        install_fonts(ctx);
        apply_style(ctx);
        Self {
            account: String::new(),
            password: String::new(),
            game_root: default_game_root(),
            language: "TW".into(),
            threads: 8,
            shared: Arc::new(Mutex::new(Shared::default())),
            sample: None,
            speed: 0.0,
        }
    }

    fn begin(&self, status: &str) -> bool {
        let mut shared = self.shared.lock().unwrap();
        if shared.busy {
            return false;
        }
        shared.busy = true;
        shared.status = status.into();
        true
    }

    fn start_login(&self, ctx: &egui::Context) {
        if !self.begin("Signing in ...") {
            return;
        }
        let shared = self.shared.clone();
        let ctx = ctx.clone();
        let account = self.account.clone();
        let password = self.password.clone();
        thread::spawn(move || {
            let result = login::login(ACCOUNT_URL, &account, &password);
            let mut shared = shared.lock().unwrap();
            match result {
                Ok(session) => {
                    shared.log.push(format!(
                        "signed in: UserNo={} ({})",
                        session.user_no, session.user_name
                    ));
                    match login::server_list(ACCOUNT_URL) {
                        Ok(list) if !list.is_empty() => {
                            let entry = &list[0];
                            shared.log.push(format!(
                                "server {} {}:{}",
                                entry.name, entry.address, entry.port
                            ));
                            shared.server = Some(Server {
                                host: entry.address.clone(),
                                port: entry.port,
                                name: entry.name.clone(),
                            });
                        }
                        _ => shared.log.push("server list unavailable".into()),
                    }
                    shared.status = format!("Signed in as {}", session.user_name);
                    shared.session = Some(Session {
                        user_no: session.user_no,
                        auth_key: session.auth_key,
                    });
                }
                Err(error) => {
                    shared.log.push(format!("sign-in failed: {error}"));
                    shared.status = format!("Sign-in failed: {error}");
                }
            }
            shared.busy = false;
            ctx.request_repaint();
        });
    }

    fn start_update(&self, ctx: &egui::Context) {
        if !self.begin("Updating ...") {
            return;
        }
        let shared = self.shared.clone();
        let ctx = ctx.clone();
        let root = PathBuf::from(&self.game_root);
        let threads = self.threads;
        thread::spawn(move || {
            let logger = {
                let shared = shared.clone();
                let ctx = ctx.clone();
                move |line: &str| {
                    shared.lock().unwrap().log.push(line.to_string());
                    ctx.request_repaint();
                }
            };
            let report = {
                let shared = shared.clone();
                let ctx = ctx.clone();
                move |snapshot: patch::Snapshot| {
                    shared.lock().unwrap().progress = Some(Progress {
                        downloaded: snapshot.downloaded_bytes,
                        total: snapshot.total_bytes,
                        files_done: snapshot.files_done,
                        total_files: snapshot.total_files,
                        current: snapshot.current,
                    });
                    ctx.request_repaint();
                }
            };
            let result = patch::run(&root, HASHFILE_URL, threads, &logger, &report);
            let mut shared = shared.lock().unwrap();
            match result {
                Ok(stats) => {
                    shared.log.push(format!(
                        "update done: {:.2} GB, {} files, {} failures",
                        stats.downloaded_bytes as f64 / 1e9,
                        stats.files_done,
                        stats.hash_failures
                    ));
                    shared.status = if stats.hash_failures == 0 {
                        "Game up to date".into()
                    } else {
                        "Update incomplete, run again".into()
                    };
                }
                Err(error) => {
                    shared.log.push(format!("update failed: {error}"));
                    shared.status = format!("Update failed: {error}");
                }
            }
            shared.progress = None;
            shared.busy = false;
            ctx.request_repaint();
        });
    }

    fn start_play(&self) {
        let mut shared = self.shared.lock().unwrap();
        let (Some(session), Some(server)) = (&shared.session, &shared.server) else {
            shared.log.push("sign in first".into());
            return;
        };
        let account = session.user_no.to_string();
        let ticket = session.auth_key.clone();
        let host = server.host.clone();
        let port = server.port.to_string();
        let name = server.name.clone();
        let root = self.game_root.clone();
        let language = self.language.clone();
        match spawn_handoff(&account, &ticket, &host, &port, &name, &root, &language) {
            Ok(pid) => {
                shared.log.push(format!("game launched (handoff pid {pid})"));
                shared.status = "Playing".into();
            }
            Err(error) => {
                shared.log.push(format!("launch failed: {error}"));
                shared.status = format!("Launch failed: {error}");
            }
        }
    }

    fn snapshot(&self) -> View {
        let shared = self.shared.lock().unwrap();
        View {
            busy: shared.busy,
            status: shared.status.clone(),
            logged_in: shared.session.is_some(),
            server: shared
                .server
                .as_ref()
                .map(|server| (server.name.clone(), server.host.clone(), server.port)),
            progress: shared.progress.as_ref().map(|progress| {
                (
                    progress.downloaded,
                    progress.total,
                    progress.files_done,
                    progress.total_files,
                    progress.current.clone(),
                )
            }),
            log: shared.log.iter().rev().take(200).rev().cloned().collect(),
        }
    }

    fn tick_speed(&mut self, downloaded: u64) {
        let now = Instant::now();
        match self.sample {
            Some((last_time, last_bytes)) => {
                let elapsed = now.duration_since(last_time).as_secs_f64();
                if elapsed >= 0.6 {
                    let delta = downloaded.saturating_sub(last_bytes) as f64;
                    self.speed = delta / elapsed;
                    self.sample = Some((now, downloaded));
                }
            }
            None => self.sample = Some((now, downloaded)),
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, root_ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = root_ui.ctx().clone();
        let view = self.snapshot();
        if let Some((downloaded, ..)) = view.progress {
            self.tick_speed(downloaded);
        } else {
            self.sample = None;
            self.speed = 0.0;
        }

        egui::CentralPanel::default().show(root_ui, |ui| {
            header(ui, &view);
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.add_space(26.0);
                ui.vertical(|ui| {
                    ui.set_max_width(ui.available_width() - 26.0);
                    self.body(ui, &ctx, &view);
                });
            });
        });
    }
}

impl App {
    fn body(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, view: &View) {
        let busy = view.busy;
        ui.add_space(16.0);

        eyebrow(ui, "ACCOUNT");
        ui.add_space(6.0);
        egui::Grid::new("form")
            .num_columns(2)
            .spacing([14.0, 10.0])
            .min_col_width(96.0)
            .show(ui, |ui| {
                ui.label("Username");
                ui.add_enabled(
                    !busy,
                    egui::TextEdit::singleline(&mut self.account)
                        .desired_width(260.0)
                        .hint_text("account"),
                );
                ui.end_row();
                ui.label("Password");
                ui.add_enabled(
                    !busy,
                    egui::TextEdit::singleline(&mut self.password)
                        .password(true)
                        .desired_width(260.0),
                );
                ui.end_row();
            });

        ui.add_space(10.0);
        if ui
            .add_enabled(!busy, egui::Button::new("Sign in").min_size(Vec2::new(120.0, 30.0)))
            .clicked()
        {
            self.start_login(ctx);
        }

        if let Some((name, host, port)) = &view.server {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(name).color(ACCENT_HI).strong());
                ui.label(egui::RichText::new(format!("{host}:{port}")).color(DIM));
            });
        }

        ui.add_space(20.0);
        rule(ui);
        ui.add_space(18.0);

        eyebrow(ui, "GAME");
        ui.add_space(6.0);
        egui::Grid::new("install")
            .num_columns(2)
            .spacing([14.0, 10.0])
            .min_col_width(96.0)
            .show(ui, |ui| {
                ui.label("Folder");
                ui.add_enabled(
                    !busy,
                    egui::TextEdit::singleline(&mut self.game_root).desired_width(420.0),
                );
                ui.end_row();
                ui.label("Language");
                ui.horizontal(|ui| {
                    ui.add_enabled(
                        !busy,
                        egui::TextEdit::singleline(&mut self.language).desired_width(70.0),
                    );
                    ui.add_space(12.0);
                    ui.label(egui::RichText::new("Parallel").color(DIM));
                    ui.add_enabled(!busy, egui::Slider::new(&mut self.threads, 1..=32));
                });
                ui.end_row();
            });

        ui.add_space(16.0);
        ui.horizontal(|ui| {
            let play = egui::Button::new(
                egui::RichText::new("PLAY").size(17.0).strong().color(BG),
            )
            .fill(ACCENT)
            .min_size(Vec2::new(150.0, 44.0));
            if ui.add_enabled(!busy && view.logged_in, play).clicked() {
                self.start_play();
            }
            ui.add_space(10.0);
            let update = egui::Button::new(
                egui::RichText::new("Download / Update").size(15.0).color(BONE),
            )
            .min_size(Vec2::new(190.0, 44.0));
            if ui.add_enabled(!busy, update).clicked() {
                self.start_update(ctx);
            }
        });

        if let Some((downloaded, total, files_done, total_files, current)) = &view.progress {
            ui.add_space(16.0);
            let fraction = if *total > 0 {
                *downloaded as f32 / *total as f32
            } else {
                0.0
            };
            ui.add(
                egui::ProgressBar::new(fraction)
                    .fill(ACCENT)
                    .desired_height(10.0)
                    .corner_radius(CornerRadius::same(5))
                    .show_percentage(),
            );
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(format!(
                        "{files_done}/{total_files} files   {:.2} / {:.2} GB",
                        *downloaded as f64 / 1e9,
                        *total as f64 / 1e9
                    ))
                    .color(BONE),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        egui::RichText::new(speed_eta(self.speed, *total, *downloaded))
                            .color(DIM),
                    );
                });
            });
            ui.add_space(2.0);
            ui.label(egui::RichText::new(current).color(DIM).monospace().size(11.0));
        }

        ui.add_space(18.0);
        rule(ui);
        ui.add_space(8.0);
        egui::CollapsingHeader::new(egui::RichText::new("Log").color(DIM).size(12.0))
            .default_open(true)
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .max_height(150.0)
                    .stick_to_bottom(true)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for line in &view.log {
                            ui.label(
                                egui::RichText::new(line).monospace().size(11.5).color(DIM),
                            );
                        }
                    });
            });
        ui.add_space(10.0);
    }
}

fn header(ui: &mut egui::Ui, view: &View) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 96.0), egui::Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::ZERO, RAISED);
    let accent_bar = egui::Rect::from_min_max(
        rect.left_top(),
        egui::pos2(rect.left() + 4.0, rect.bottom()),
    );
    painter.rect_filled(accent_bar, CornerRadius::ZERO, ACCENT);
    painter.text(
        rect.left_top() + Vec2::new(26.0, 26.0),
        egui::Align2::LEFT_TOP,
        "TERA",
        FontId::proportional(34.0),
        ACCENT_HI,
    );
    painter.text(
        rect.left_top() + Vec2::new(28.0, 66.0),
        egui::Align2::LEFT_TOP,
        "LAZEBOT LAUNCHER",
        FontId::proportional(12.0),
        DIM,
    );

    let (dot, text) = if view.busy {
        (ACCENT, view.status.as_str())
    } else if view.logged_in {
        (GOOD, view.status.as_str())
    } else if view.status.contains("failed") {
        (BAD, view.status.as_str())
    } else {
        (DIM, view.status.as_str())
    };
    let pill_right = rect.right() - 20.0;
    let center_y = rect.center().y;
    let galley = painter.layout_no_wrap(text.to_string(), FontId::proportional(13.0), BONE);
    let text_width = galley.size().x;
    let pill_width = text_width + 40.0;
    let pill = egui::Rect::from_min_max(
        egui::pos2(pill_right - pill_width, center_y - 15.0),
        egui::pos2(pill_right, center_y + 15.0),
    );
    painter.rect_filled(pill, CornerRadius::same(15), PANEL);
    painter.rect_stroke(
        pill,
        CornerRadius::same(15),
        Stroke::new(1.0, LINE),
        egui::StrokeKind::Inside,
    );
    painter.circle_filled(egui::pos2(pill.left() + 16.0, center_y), 4.0, dot);
    painter.galley(egui::pos2(pill.left() + 28.0, center_y - galley.size().y / 2.0), galley, BONE);
}

fn eyebrow(ui: &mut egui::Ui, text: &str) {
    ui.add(egui::Label::new(
        egui::RichText::new(text)
            .size(11.0)
            .color(DIM)
            .extra_letter_spacing(2.0),
    ));
}

fn rule(ui: &mut egui::Ui) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 1.0), egui::Sense::hover());
    ui.painter()
        .hline(rect.x_range(), rect.center().y, Stroke::new(1.0, LINE));
}

fn speed_eta(speed: f64, total: u64, downloaded: u64) -> String {
    if speed < 1.0 {
        return "measuring ...".into();
    }
    let remaining = total.saturating_sub(downloaded) as f64;
    let seconds = (remaining / speed) as u64;
    format!(
        "{}/s   {} left",
        human_rate(speed),
        human_duration(seconds)
    )
}

fn human_rate(bytes_per_second: f64) -> String {
    let units = ["B", "KB", "MB", "GB"];
    let mut value = bytes_per_second;
    let mut unit = 0;
    while value >= 1024.0 && unit < units.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", units[unit])
}

fn human_duration(seconds: u64) -> String {
    let hours = seconds / 3600;
    let minutes = (seconds % 3600) / 60;
    let secs = seconds % 60;
    if hours > 0 {
        format!("{hours}h{minutes:02}m")
    } else if minutes > 0 {
        format!("{minutes}m{secs:02}s")
    } else {
        format!("{secs}s")
    }
}

fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let candidates = [
        ("cjk", "/System/Library/Fonts/Supplemental/Songti.ttc"),
        ("korean", "/System/Library/Fonts/Supplemental/AppleGothic.ttf"),
        ("wide", "/System/Library/Fonts/Supplemental/Arial Unicode.ttf"),
    ];
    let mut installed = Vec::new();
    for (key, path) in candidates {
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        fonts.font_data.insert(
            key.to_owned(),
            std::sync::Arc::new(egui::FontData::from_owned(bytes)),
        );
        installed.push(key.to_owned());
    }
    if installed.is_empty() {
        return;
    }
    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        let entry = fonts.families.entry(family).or_default();
        for key in &installed {
            if !entry.contains(key) {
                entry.push(key.clone());
            }
        }
    }
    ctx.set_fonts(fonts);
}

fn apply_style(ctx: &egui::Context) {
    let theme = egui::Theme::Dark;
    let mut style = (*ctx.style_of(theme)).clone();
    style
        .text_styles
        .insert(TextStyle::Heading, FontId::proportional(26.0));
    style
        .text_styles
        .insert(TextStyle::Body, FontId::proportional(13.5));
    style
        .text_styles
        .insert(TextStyle::Button, FontId::proportional(14.0));
    style
        .text_styles
        .insert(TextStyle::Monospace, FontId::monospace(12.0));
    style
        .text_styles
        .insert(TextStyle::Small, FontId::proportional(11.0));

    let visuals = &mut style.visuals;
    visuals.dark_mode = true;
    visuals.override_text_color = Some(BONE);
    visuals.panel_fill = BG;
    visuals.window_fill = PANEL;
    visuals.extreme_bg_color = Color32::from_rgb(0x0b, 0x0c, 0x0e);
    visuals.faint_bg_color = RAISED;
    visuals.hyperlink_color = ACCENT_HI;
    visuals.error_fg_color = BAD;
    visuals.window_stroke = Stroke::new(1.0, LINE);
    visuals.selection.bg_fill = ACCENT.gamma_multiply(0.55);
    visuals.selection.stroke = Stroke::new(1.0, ACCENT_HI);

    let radius = CornerRadius::same(7);
    for widget in [
        &mut visuals.widgets.noninteractive,
        &mut visuals.widgets.inactive,
        &mut visuals.widgets.hovered,
        &mut visuals.widgets.active,
        &mut visuals.widgets.open,
    ] {
        widget.corner_radius = radius;
        widget.fg_stroke = Stroke::new(1.0, BONE);
        widget.bg_stroke = Stroke::new(1.0, LINE);
    }
    visuals.widgets.noninteractive.bg_fill = PANEL;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, DIM);
    visuals.widgets.inactive.bg_fill = RAISED;
    visuals.widgets.inactive.weak_bg_fill = RAISED;
    visuals.widgets.hovered.bg_fill = LINE;
    visuals.widgets.hovered.weak_bg_fill = LINE;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT);
    visuals.widgets.active.bg_fill = ACCENT;
    visuals.widgets.active.weak_bg_fill = ACCENT;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT_HI);

    style.spacing.item_spacing = Vec2::new(9.0, 7.0);
    style.spacing.button_padding = Vec2::new(14.0, 7.0);
    style.spacing.window_margin = Margin::same(0);
    style.spacing.scroll = egui::style::ScrollStyle::thin();

    ctx.set_style_of(theme, std::sync::Arc::new(style));
    ctx.set_theme(theme);
}

fn default_game_root() -> String {
    if cfg!(windows) {
        "C:\\Games\\TERA Lazebot".into()
    } else {
        std::env::var("HOME")
            .map(|home| {
                format!("{home}/Library/Application Support/CrossOver/Bottles/tera/drive_c/Games/TERA Lazebot")
            })
            .unwrap_or_else(|_| "TERA Lazebot".into())
    }
}

#[cfg(not(windows))]
fn to_windows_path(root: &str) -> String {
    match root.split_once("/drive_c/") {
        Some((_, tail)) => format!("C:\\{}", tail.replace('/', "\\")),
        None => root.to_string(),
    }
}

#[cfg(windows)]
fn handoff_exe() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(PathBuf::from))
        .unwrap_or_default()
        .join("tera-launcher.exe")
}

#[cfg(windows)]
fn spawn_handoff(
    account: &str,
    ticket: &str,
    host: &str,
    port: &str,
    name: &str,
    root: &str,
    language: &str,
) -> Result<u32, String> {
    Command::new(handoff_exe())
        .args(["--account", account, "--ticket", ticket, "--host", host])
        .args(["--port", port, "--server-name", name])
        .args(["--game-root", root, "--language", language])
        .spawn()
        .map(|child| child.id())
        .map_err(|error| format!("{error}"))
}

#[cfg(not(windows))]
fn spawn_handoff(
    account: &str,
    ticket: &str,
    host: &str,
    port: &str,
    name: &str,
    root: &str,
    language: &str,
) -> Result<u32, String> {
    let cxstart = "/Applications/CrossOver.app/Contents/SharedSupport/CrossOver/bin/cxstart";
    let windows_root = to_windows_path(root);
    Command::new(cxstart)
        .args(["--bottle", "tera", "--no-wait"])
        .arg("C:\\Games\\LazebotLauncher\\tera-launcher.exe")
        .args(["--account", account, "--ticket", ticket, "--host", host])
        .args(["--port", port, "--server-name", name])
        .args(["--game-root", &windows_root, "--language", language])
        .spawn()
        .map(|child| child.id())
        .map_err(|error| format!("{error}"))
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([860.0, 640.0])
            .with_min_inner_size([720.0, 560.0]),
        ..Default::default()
    };
    eframe::run_native(
        "TERA Lazebot Launcher",
        options,
        Box::new(|context| Ok(Box::new(App::new(&context.egui_ctx)))),
    )
}
