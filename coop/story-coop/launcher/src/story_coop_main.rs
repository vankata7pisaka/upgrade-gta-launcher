//! GTA VI Story Mode Co-op — Unified Host & Client GUI Launcher.
//!
//! Styled after the ReVIvedMP 3.0 Vice aesthetic (obsidian dark surfaces, neon violet accents,
//! palm tree mark, top nav bar, live status strip, and 2-column quick-stats layout), tailored
//! specifically for 2-player Story Mode Co-op (Jason & Lucia) with a full multi-savegame picker!

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::Child;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Color32, CornerRadius, FontId, Layout, Margin, RichText, Sense, Stroke, StrokeKind, TextureHandle,
    Ui, Vec2,
};
use revived_launcher::larp::{self, Console};
use revived_launcher::story_coop::{
    self, CoopLauncherConfig, HostProbeResult, SaveCatalogItem, SaveCategory, SelectedSave, COOP_VERSION,
};
use revived_launcher::theme::{self, Palette, THEMES};

const PALM_PNG: &[u8] = include_bytes!("../assets/palm.png");

fn c32(rgb: [u8; 3]) -> Color32 {
    Color32::from_rgb(rgb[0], rgb[1], rgb[2])
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Host,
    Join,
    Saves,
    Settings,
    Info,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SaveFilter {
    All,
    Personal,
    Campaigns,
    Backups,
}

struct RunningServer {
    child: Child,
    started_at: Instant,
    port: u16,
    sync_port: u16,
}

enum JoinJobMsg {
    Status(String),
    Done(Result<String, String>),
}

struct App {
    kit_dir: PathBuf,
    has_server_exe: bool,
    cfg: CoopLauncherConfig,
    tab: Tab,
    palm: Option<TextureHandle>,

    // Host & Server state
    server: Option<RunningServer>,
    server_logs: Arc<Mutex<VecDeque<String>>>,
    local_ips: Vec<(String, String)>,
    show_password: bool,
    snapshot_name: String,

    // Save catalog
    catalog: Vec<SaveCatalogItem>,
    save_filter: SaveFilter,
    save_search: String,
    preview_save_idx: Option<usize>,

    // Join (Client) state
    probe_rx: Option<Receiver<Result<HostProbeResult, String>>>,
    probe_result: Option<Result<HostProbeResult, String>>,
    probing: bool,
    join_rx: Option<Receiver<JoinJobMsg>>,
    join_busy: bool,

    // Toast / banner
    banner: Option<(Color32, String, Instant)>,
    larp_check: larp::LarpCheck,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let kit_dir = revived_launcher::exe_dir();
        let has_server_exe = kit_dir.join("story-coop-server.exe").is_file();
        let cfg = CoopLauncherConfig::load(&kit_dir, has_server_exe);
        theme::set(&cfg.theme);

        let palm = image::load_from_memory(PALM_PNG).ok().map(|img| {
            let rgba = img.to_rgba8();
            let size = [rgba.width() as usize, rgba.height() as usize];
            let tex = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
            cc.egui_ctx.load_texture("palm-logo", tex, egui::TextureOptions::LINEAR)
        });

        let larp_check = larp::check(&cfg.larp_root);
        let catalog = story_coop::scan_save_catalog(&kit_dir, &cfg.larp_root);
        let preview_save_idx = find_selected_index(&catalog, &cfg.selected_save).or_else(|| (!catalog.is_empty()).then_some(0));

        Self {
            kit_dir,
            has_server_exe,
            tab: if has_server_exe { Tab::Host } else { Tab::Join },
            cfg,
            palm,
            server: None,
            server_logs: Arc::new(Mutex::new(VecDeque::with_capacity(200))),
            local_ips: story_coop::local_ipv4s(),
            show_password: false,
            snapshot_name: String::new(),
            catalog,
            save_filter: SaveFilter::All,
            save_search: String::new(),
            preview_save_idx,
            probe_rx: None,
            probe_result: None,
            probing: false,
            join_rx: None,
            join_busy: false,
            banner: None,
            larp_check,
        }
    }

    fn pal(&self) -> &'static Palette {
        theme::current()
    }

    fn save_cfg(&self) {
        let _ = self.cfg.save(&self.kit_dir);
    }

    fn set_banner(&mut self, color: Color32, msg: impl Into<String>) {
        self.banner = Some((color, msg.into(), Instant::now()));
    }

    fn refresh_catalog(&mut self) {
        self.larp_check = larp::check(&self.cfg.larp_root);
        self.catalog = story_coop::scan_save_catalog(&self.kit_dir, &self.cfg.larp_root);
        self.preview_save_idx =
            find_selected_index(&self.catalog, &self.cfg.selected_save).or_else(|| (!self.catalog.is_empty()).then_some(0));
    }

    fn push_log(&self, line: String) {
        if let Ok(mut q) = self.server_logs.lock() {
            q.push_back(line);
            while q.len() > 200 {
                q.pop_front();
            }
        }
    }

    fn poll_background(&mut self) {
        // Check if managed server exited on its own
        if let Some(srv) = &mut self.server {
            if let Ok(Some(status)) = srv.child.try_wait() {
                self.push_log(format!("[launcher] server exited ({status})"));
                self.server = None;
                self.set_banner(c32(self.pal().warn), format!("Story Co-op Server stopped ({status})"));
            }
        }
        // Poll host probe
        if let Some(rx) = &self.probe_rx {
            if let Ok(res) = rx.try_recv() {
                self.probing = false;
                self.probe_rx = None;
                if let Ok(ok) = &res {
                    let ip = self.cfg.host_ip.clone();
                    let p = self.cfg.port;
                    let sp = self.cfg.sync_port;
                    let t = ok.meta.title.clone();
                    self.cfg.remember_host(&ip, p, sp, &t);
                    self.save_cfg();
                }
                self.probe_result = Some(res);
            }
        }
        // Poll join worker
        let mut status_updates = Vec::new();
        let mut finished = None;
        if let Some(rx) = &self.join_rx {
            while let Ok(msg) = rx.try_recv() {
                match msg {
                    JoinJobMsg::Status(s) => status_updates.push(s),
                    JoinJobMsg::Done(res) => finished = Some(res),
                }
            }
        }
        for s in status_updates {
            self.set_banner(c32(self.pal().accent_text), s);
        }
        if let Some(res) = finished {
            self.join_busy = false;
            self.join_rx = None;
            match res {
                Ok(ok) => self.set_banner(c32(self.pal().good), ok),
                Err(e) => self.set_banner(c32(self.pal().bad), e),
            }
        }
    }

    fn stop_server(&mut self) {
        if let Some(mut srv) = self.server.take() {
            let _ = srv.child.kill();
            let _ = srv.child.wait();
            self.push_log("[launcher] server stopped.".into());
            self.set_banner(c32(self.pal().muted), "Story Co-op Server stopped.");
        }
    }

    fn start_or_restart_server(&mut self, restart_if_running: bool) -> Result<(PathBuf, String), String> {
        // Another save than the one it runs with: an upload on its way would go over the new one.
        let another = self.cfg.selected_save != SelectedSave::CurrentCampaign;
        if another {
            self.stop_server();
        }
        if self.server.is_none() && story_coop::stop_stray_servers(&self.kit_dir) {
            self.push_log("[launcher] stopped a server that was still running from before.".into());
        }
        let (changed, cur_zip, title) = story_coop::materialize_host_save(&self.kit_dir, &self.cfg.selected_save)
            .map_err(|e| format!("Save prep failed: {e}"))?;
        // From here on what they picked IS the co-op campaign. Left selected (as it was when it equalled the shared save
        // already), the next start put the old slot over everything played since.
        self.cfg.selected_save = SelectedSave::CurrentCampaign;
        let toml_file = self.kit_dir.join("story-coop-server.toml");
        let settings_before = std::fs::read(&toml_file).ok();
        let toml_path = story_coop::write_server_toml_nobom(&self.kit_dir, &self.cfg)
            .map_err(|e| format!("Config write failed: {e}"))?;
        let settings_changed = std::fs::read(&toml_file).ok() != settings_before;
        self.save_cfg();

        // (The password or the character, too: the game was started with the new ones and the server had the old.)
        let need_restart = restart_if_running
            || changed
            || settings_changed
            || self.server.as_ref().is_some_and(|s| s.port != self.cfg.port || s.sync_port != self.cfg.sync_port);
        if self.server.is_some() && need_restart {
            self.stop_server();
        }
        if self.server.is_none() {
            let mut child = story_coop::spawn_server(&self.kit_dir, &toml_path)
                .map_err(|e| format!("Could not start server: {e}"))?;
            if let Some(stdout) = child.stdout.take() {
                let logs = Arc::clone(&self.server_logs);
                std::thread::spawn(move || {
                    for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                        if let Ok(mut q) = logs.lock() {
                            q.push_back(line);
                            while q.len() > 200 {
                                q.pop_front();
                            }
                        }
                    }
                });
            }
            if let Some(stderr) = child.stderr.take() {
                let logs = Arc::clone(&self.server_logs);
                std::thread::spawn(move || {
                    for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                        if let Ok(mut q) = logs.lock() {
                            q.push_back(format!("[err] {line}"));
                            while q.len() > 200 {
                                q.pop_front();
                            }
                        }
                    }
                });
            }
            self.push_log(format!(
                "[launcher] started story-coop-server.exe (UDP {} / TCP {}) with save '{title}'",
                self.cfg.port, self.cfg.sync_port
            ));
            self.server = Some(RunningServer {
                child,
                started_at: Instant::now(),
                port: self.cfg.port,
                sync_port: self.cfg.sync_port,
            });
        }
        self.refresh_catalog();
        Ok((cur_zip, title))
    }

    /// The game's last save never reached the shared save: which of the two goes on is the player's to say.
    fn settle_last_save(&mut self) -> std::io::Result<()> {
        // Another campaign is to be played: nothing to choose, only to keep.
        let resume = self.cfg.selected_save == SelectedSave::CurrentCampaign;
        let save = match story_coop::find_unsynced_save(&self.kit_dir, &self.cfg.larp_root) {
            Ok(Some(save)) => save,
            Ok(None) => return Ok(()),
            // (A shared save that can't be read is about to be replaced: no reason to stop.)
            Err(_) if !resume => return Ok(()),
            Err(e) => return Err(e),
        };
        let share = resume
            && rfd::MessageDialog::new()
                .set_level(rfd::MessageLevel::Warning)
                .set_title("Story Co-op")
                .set_description(format!(
                    "LarpCity has a newer save that is not in the shared save:\n\n{} ({})\n\nYes: it is from co-op. Continue from it, and share it with your friend.\n\nNo: it is from playing alone, or not wanted. Continue from the shared save; this one is kept in shared-save\\backups.",
                    save.title,
                    story_coop::fmt_time(save.modified)
                ))
                .set_buttons(rfd::MessageButtons::YesNo)
                .show()
                == rfd::MessageDialogResult::Yes;
        if share {
            self.stop_server();
            story_coop::stop_stray_servers(&self.kit_dir);
        }
        story_coop::settle_unsynced_save(&self.kit_dir, &save, share)
    }

    fn host_and_play(&mut self) {
        if !self.larp_check.is_larp() {
            self.tab = Tab::Settings;
            self.set_banner(c32(self.pal().bad), "Set your runtime folder first (Settings tab).");
            return;
        }
        if let Err(e) = self.settle_last_save() {
            self.set_banner(c32(self.pal().bad), format!("Your last save could not be looked after: {e}"));
            return;
        }
        let (cur_zip, title) = match self.start_or_restart_server(false) {
            Ok(v) => v,
            Err(e) => {
                self.set_banner(c32(self.pal().bad), e);
                return;
            }
        };
        if let Err(e) = story_coop::install_save_zip_to_larp(&self.cfg.larp_root, &cur_zip) {
            self.set_banner(c32(self.pal().bad), format!("Save install failed: {e}"));
            return;
        }
        if let Err(e) = story_coop::install_story_coop_dll(&self.kit_dir, &self.cfg.larp_root) {
            self.set_banner(c32(self.pal().bad), format!("Mod install failed: {e}"));
            return;
        }
        let addr = format!("127.0.0.1:{}", self.cfg.port);
        match story_coop::launch_larp(
            &self.kit_dir,
            &self.cfg.larp_root,
            &addr,
            &self.cfg.name,
            &self.cfg.password,
            self.cfg.console,
            true,
            None,
        ) {
            Ok(_) => {
                self.set_banner(
                    c32(self.pal().good),
                    format!(
                        "Launched {} as {} ({}) — Save: '{}'",
                        self.larp_check.runtime.label(),
                        self.cfg.name,
                        self.cfg.character.to_uppercase(),
                        title
                    ),
                );
            }
            Err(e) => self.set_banner(c32(self.pal().bad), format!("Failed to launch {}: {e}", self.larp_check.runtime.label())),
        }
    }

    fn start_probe(&mut self) {
        let ip = self.cfg.host_ip.trim().to_string();
        if ip.is_empty() {
            self.set_banner(c32(self.pal().warn), "Enter the Host's IP address first.");
            return;
        }
        let port = self.cfg.sync_port;
        let pw = self.cfg.password.clone();
        let (tx, rx) = mpsc::channel();
        self.probe_rx = Some(rx);
        self.probing = true;
        std::thread::spawn(move || {
            let res = story_coop::probe_host_save_meta(&ip, port, &pw).map_err(|e| e.to_string());
            let _ = tx.send(res);
        });
    }

    fn join_host(&mut self) {
        if !self.larp_check.is_larp() {
            self.tab = Tab::Settings;
            self.set_banner(c32(self.pal().bad), "Set your runtime folder first (Settings tab).");
            return;
        }
        let ip = self.cfg.host_ip.trim().to_string();
        if ip.is_empty() {
            self.set_banner(c32(self.pal().warn), "Enter the Host's IP address first.");
            return;
        }
        self.cfg.remember_host(&ip, self.cfg.port, self.cfg.sync_port, "");
        self.save_cfg();

        let kit_dir = self.kit_dir.clone();
        let larp_root = self.cfg.larp_root.clone();
        let port = self.cfg.port;
        let sync_port = self.cfg.sync_port;
        let pw = self.cfg.password.clone();
        let name = self.cfg.name.clone();
        let console = self.cfg.console;
        let (tx, rx) = mpsc::channel();
        self.join_rx = Some(rx);
        self.join_busy = true;

        std::thread::spawn(move || {
            let run = || -> Result<String, String> {
                let _ = tx.send(JoinJobMsg::Status(format!(
                    "Downloading shared save from {ip}:{sync_port}..."
                )));
                let (meta, tmp_zip) = story_coop::download_host_save(&ip, sync_port, &pw)
                    .map_err(|e| format!("Save sync failed ({ip}:{sync_port}): {e}"))?;
                let _ = tx.send(JoinJobMsg::Status(format!(
                    "SHA-256 OK — installing '{}' (Rev #{})...",
                    meta.title, meta.revision
                )));
                let install_res = story_coop::install_save_zip_to_larp(&larp_root, &tmp_zip);
                let _ = std::fs::remove_file(&tmp_zip);
                install_res.map_err(|e| format!("Save install failed: {e}"))?;
                story_coop::install_story_coop_dll(&kit_dir, &larp_root)
                    .map_err(|e| format!("Mod install failed: {e}"))?;
                let rt_name = larp::check(&larp_root).runtime.label();
                let _ = tx.send(JoinJobMsg::Status(format!("Launching {rt_name} -> {ip}:{port}...")));
                story_coop::launch_larp(
                    &kit_dir,
                    &larp_root,
                    &format!("{ip}:{port}"),
                    &name,
                    &pw,
                    console,
                    false,
                    Some(meta.revision),
                )
                .map_err(|e| format!("Failed to launch {rt_name}: {e}"))?;
                Ok(format!(
                    "Connected to {ip}:{port} as {name} — Save '{}' (Rev #{}) synced!",
                    meta.title, meta.revision
                ))
            };
            let _ = tx.send(JoinJobMsg::Done(run()));
        });
    }

    // ---------- UI Drawing (ReVIvedMP 3.0 Vice Theme) ----------

    fn apply_theme(&self, ctx: &egui::Context) {
        let p = self.pal();
        let mut visuals = if p.light { egui::Visuals::light() } else { egui::Visuals::dark() };
        visuals.panel_fill = c32(p.page);
        visuals.window_fill = c32(p.card);
        visuals.extreme_bg_color = c32(p.field);
        visuals.faint_bg_color = c32(p.raised);
        visuals.override_text_color = Some(c32(p.ink));
        visuals.selection.bg_fill = c32(p.selection);
        visuals.selection.stroke = Stroke::new(1.0, c32(p.accent_text));
        visuals.widgets.noninteractive.bg_fill = c32(p.card);
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, c32(p.line));
        visuals.widgets.inactive.bg_fill = c32(p.raised);
        visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, c32(p.edge));
        visuals.widgets.hovered.bg_fill = c32(p.hover);
        visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, c32(p.accent));
        visuals.widgets.active.bg_fill = c32(p.selection);
        visuals.widgets.active.bg_stroke = Stroke::new(1.0, c32(p.neon));
        ctx.set_visuals(visuals);
    }

    fn top_bar(&mut self, ui: &mut Ui) {
        let p = self.pal();
        egui::Panel::top("top-nav")
            .resizable(false)
            .frame(
                egui::Frame::NONE
                    .fill(c32(p.page))
                    .inner_margin(Margin::symmetric(20, 10))
                    .stroke(Stroke::new(1.0, c32(p.line))),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    // Brand logo (palm + Story Co-op + neon underline)
                    ui.horizontal(|ui| {
                        if let Some(tex) = &self.palm {
                            ui.image((tex.id(), Vec2::splat(28.0)));
                        }
                        ui.vertical(|ui| {
                            ui.label(RichText::new("Story Co-op").size(19.0).strong().color(c32(p.ink)));
                            let (rect, _) = ui.allocate_exact_size(Vec2::new(104.0, 2.0), Sense::hover());
                            ui.painter().rect_filled(rect, CornerRadius::same(1), c32(p.neon));
                        });
                    });

                    ui.add_space(16.0);
                    let tabs = [
                        (Tab::Host, "Host"),
                        (Tab::Join, "Join"),
                        (Tab::Saves, "Saves"),
                        (Tab::Settings, "Settings"),
                        (Tab::Info, "Info"),
                    ];
                    for (t, label) in tabs {
                        if nav_tab(ui, p, self.tab == t, label).clicked() {
                            self.tab = t;
                            if t == Tab::Saves || t == Tab::Host {
                                self.refresh_catalog();
                            }
                        }
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let role_badge = if self.has_server_exe { "Host + Client Kit" } else { "Friend Kit" };
                        ui.label(RichText::new(role_badge).size(12.0).color(c32(p.faint)));
                    });
                });
            });

        // Slim live status strip directly under top nav (matches screenshot!)
        egui::Panel::top("status-strip")
            .resizable(false)
            .frame(
                egui::Frame::NONE
                    .fill(c32(p.card))
                    .inner_margin(Margin::symmetric(20, 7))
                    .stroke(Stroke::new(1.0, c32(p.line))),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    let (dot_col, status_txt) = if let Some(srv) = &self.server {
                        let mins = srv.started_at.elapsed().as_secs() / 60;
                        (c32(p.good), format!("Server running · UDP {} / TCP {} · {} min", srv.port, srv.sync_port, mins))
                    } else if self.has_server_exe {
                        (c32(p.accent_text), "Server idle (ready to host)".into())
                    } else {
                        (c32(p.accent_text), "Client ready to join".into())
                    };
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                    ui.painter().circle_filled(r.center(), 4.0, dot_col);
                    ui.label(RichText::new(status_txt).size(12.5).color(c32(p.silver)));

                    ui.label(RichText::new("|").color(c32(p.line)));
                    let save_label = format!("Save: {}", self.cfg.selected_save.short_title());
                    ui.label(RichText::new(save_label).size(12.5).color(c32(p.muted)));

                    ui.label(RichText::new("|").color(c32(p.line)));
                    let (larp_txt, larp_col) = if self.larp_check.is_larp() {
                        (format!("{} OK", self.larp_check.runtime.label()), c32(p.good))
                    } else {
                        ("Set runtime folder in Settings".into(), c32(p.warn))
                    };
                    ui.label(RichText::new(larp_txt).size(12.5).color(larp_col));

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new(format!("Story Co-op v{COOP_VERSION} · GTA VI 1.0.2.1")).size(12.0).color(c32(p.faint)));
                    });
                });
            });
    }

    fn draw_banner(&mut self, ui: &mut Ui) {
        let p = self.pal();
        if let Some((col, msg, at)) = &self.banner {
            if at.elapsed() > Duration::from_secs(12) {
                self.banner = None;
                return;
            }
            let col = *col;
            let msg = msg.clone();
            egui::Frame::NONE
                .fill(c32(p.raised))
                .stroke(Stroke::new(1.0, col))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::symmetric(14, 9))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&msg).size(13.5).color(col));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.small_button("Dismiss").clicked() {
                                self.banner = None;
                            }
                        });
                    });
                });
            ui.add_space(10.0);
        }
    }

    fn draw_host_tab(&mut self, ui: &mut Ui) {
        let p = self.pal();
        let total_w = ui.available_width();
        let right_w = 340.0f32.min((total_w * 0.36).max(280.0));
        let left_w = (total_w - right_w - 18.0).max(360.0);

        ui.horizontal_top(|ui| {
            // LEFT MAIN COLUMN
            ui.vertical(|ui| {
                ui.set_width(left_w);
                ui.label(RichText::new("Host Story Co-op").size(26.0).strong().color(c32(p.ink)));
                ui.label(
                    RichText::new("Pick any GTA VI savegame, choose Jason or Lucia, and play Story Mode online with your friend.")
                        .size(13.5)
                        .color(c32(p.muted)),
                );
                ui.add_space(14.0);

                // Card 1: Active Savegame Selector
                card(ui, p, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("ACTIVE SAVEGAME").size(11.5).strong().color(c32(p.accent_text)));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if pill_btn(ui, p, "Change Save...", false).clicked() {
                                self.refresh_catalog();
                                self.tab = Tab::Saves;
                            }
                        });
                    });
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        badge(ui, p, self.cfg.selected_save.badge());
                        ui.label(RichText::new(self.cfg.selected_save.short_title()).size(16.5).strong().color(c32(p.ink)));
                    });
                    ui.add_space(6.0);
                    let meta = story_coop::read_local_meta(&self.kit_dir.join("shared-save"));
                    let hint = match &self.cfg.selected_save {
                        SelectedSave::CurrentCampaign => match meta {
                            Some(m) => format!(
                                "Resumes shared-save\\current.zip · Rev #{} · '{}' · {}",
                                m.revision,
                                m.title,
                                story_coop::fmt_size(m.size as u64)
                            ),
                            None => "Resumes shared-save\\current.zip (falls back to baseline on first run).".into(),
                        },
                        SelectedSave::PersonalSlot { container_dir, .. } => format!(
                            "Packages ONLY personal slot {container_dir} + Player + settings into a fresh shared campaign."
                        ),
                        SelectedSave::PersonalAll { .. } => {
                            "Packages ALL slots from your personal 0009000000000001 folder into a fresh shared campaign.".into()
                        }
                        SelectedSave::ZipFile { path, .. } => format!(
                            "Loads archive {} as your shared co-op save (previous current.zip is backed up automatically).",
                            path.display()
                        ),
                    };
                    ui.label(RichText::new(hint).size(12.5).color(c32(p.muted)));
                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        if chip(ui, p, matches!(self.cfg.selected_save, SelectedSave::CurrentCampaign), "Resume Co-op Campaign").clicked() {
                            self.cfg.selected_save = SelectedSave::CurrentCampaign;
                            self.save_cfg();
                        }
                        if chip(ui, p, matches!(self.cfg.selected_save, SelectedSave::PersonalSlot { .. } | SelectedSave::PersonalAll { .. }), "Pick From My Personal Saves...").clicked() {
                            self.save_filter = SaveFilter::Personal;
                            self.refresh_catalog();
                            self.tab = Tab::Saves;
                        }
                        if chip(ui, p, false, "Import .zip Save...").clicked() {
                            if let Some(path) = rfd::FileDialog::new().add_filter("Save ZIP", &["zip"]).pick_file() {
                                let label = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "Custom ZIP".into());
                                self.cfg.selected_save = SelectedSave::ZipFile { path, label };
                                self.save_cfg();
                                self.set_banner(c32(p.good), "Selected custom ZIP save! Click Host & Play to load it.");
                            }
                        }
                    });
                });

                ui.add_space(12.0);

                // Card 2: Host Session Settings
                card(ui, p, |ui| {
                    ui.label(RichText::new("SESSION SETTINGS").size(11.5).strong().color(c32(p.accent_text)));
                    ui.add_space(8.0);

                    egui::Grid::new("host-grid").num_columns(2).spacing([14.0, 10.0]).show(ui, |ui| {
                        ui.label(RichText::new("Your name").color(c32(p.silver)));
                        if ui.add(egui::TextEdit::singleline(&mut self.cfg.name).desired_width(220.0)).changed() {
                            self.save_cfg();
                        }
                        ui.end_row();

                        ui.label(RichText::new("Your protagonist").color(c32(p.silver)));
                        ui.horizontal(|ui| {
                            let is_jason = !self.cfg.character.eq_ignore_ascii_case("lucia");
                            if chip(ui, p, is_jason, "Jason (Friend = Lucia)").clicked() {
                                self.cfg.character = "jason".into();
                                self.save_cfg();
                            }
                            if chip(ui, p, !is_jason, "Lucia (Friend = Jason)").clicked() {
                                self.cfg.character = "lucia".into();
                                self.save_cfg();
                            }
                        });
                        ui.end_row();

                        ui.label(RichText::new("Console preset").color(c32(p.silver)));
                        ui.horizontal(|ui| {
                            if chip(ui, p, self.cfg.console == Console::SeriesX, "Xbox Series X").clicked() {
                                self.cfg.console = Console::SeriesX;
                                self.save_cfg();
                            }
                            if chip(ui, p, self.cfg.console == Console::SeriesS, "Xbox Series S").clicked() {
                                self.cfg.console = Console::SeriesS;
                                self.save_cfg();
                            }
                        });
                        ui.end_row();

                        ui.label(RichText::new("Ports (UDP / TCP)").color(c32(p.silver)));
                        ui.horizontal(|ui| {
                            let mut p_u32 = self.cfg.port as u32;
                            if ui.add(egui::DragValue::new(&mut p_u32).range(1024..=65530).prefix("UDP ")).changed() {
                                self.cfg.port = p_u32 as u16;
                                self.cfg.sync_port = self.cfg.port.saturating_add(1);
                                self.save_cfg();
                            }
                            let mut sp_u32 = self.cfg.sync_port as u32;
                            if ui.add(egui::DragValue::new(&mut sp_u32).range(1024..=65535).prefix("TCP ")).changed() {
                                self.cfg.sync_port = sp_u32 as u16;
                                self.save_cfg();
                            }
                        });
                        ui.end_row();

                        ui.label(RichText::new("Session password").color(c32(p.silver)));
                        ui.horizontal(|ui| {
                            let te = egui::TextEdit::singleline(&mut self.cfg.password)
                                .password(!self.show_password)
                                .hint_text("Optional (leave blank for none)")
                                .desired_width(220.0);
                            if ui.add(te).changed() {
                                self.save_cfg();
                            }
                            if ui.small_button(if self.show_password { "Hide" } else { "Show" }).clicked() {
                                self.show_password = !self.show_password;
                            }
                        });
                        ui.end_row();
                    });

                    ui.add_space(14.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        if !self.has_server_exe {
                            ui.label(
                                RichText::new("story-coop-server.exe not found in this folder (use the Host-Kit to host).")
                                    .color(c32(p.warn)),
                            );
                        } else {
                            if pill_btn(ui, p, "Host & Play", true).clicked() {
                                self.host_and_play();
                            }
                            if self.server.is_some() {
                                if pill_btn(ui, p, "Restart Server", false).clicked() {
                                    match self.start_or_restart_server(true) {
                                        Ok((_, t)) => self.set_banner(c32(p.good), format!("Server restarted with save '{t}'.")),
                                        Err(e) => self.set_banner(c32(p.bad), e),
                                    }
                                }
                                if pill_btn(ui, p, "Stop Server", false).clicked() {
                                    self.stop_server();
                                }
                            } else if pill_btn(ui, p, "Start Server Only", false).clicked() {
                                match self.start_or_restart_server(false) {
                                    Ok((_, t)) => self.set_banner(c32(p.good), format!("Server started with save '{t}'.")),
                                    Err(e) => self.set_banner(c32(p.bad), e),
                                }
                            }
                        }
                    });
                });
            });

            ui.add_space(14.0);

            // RIGHT QUICK STATS SIDEBAR (matches screenshot!)
            ui.vertical(|ui| {
                ui.set_width(right_w);
                card(ui, p, |ui| {
                    ui.label(RichText::new("QUICK STATS").size(11.5).strong().color(c32(p.accent_text)));
                    ui.add_space(4.0);
                    ui.label(RichText::new("Story Co-op Server").size(18.0).strong().color(c32(p.ink)));
                    let state_line = if let Some(srv) = &self.server {
                        format!("Running on UDP {} + TCP {}", srv.port, srv.sync_port)
                    } else {
                        "Not started yet".into()
                    };
                    ui.label(RichText::new(state_line).size(12.5).color(c32(p.muted)));
                    ui.add_space(10.0);

                    let tile_w = (right_w - 36.0) / 2.0;
                    let meta = story_coop::read_local_meta(&self.kit_dir.join("shared-save"));
                    ui.horizontal(|ui| {
                        let up_val = self
                            .server
                            .as_ref()
                            .map(|s| format!("{} min", s.started_at.elapsed().as_secs() / 60))
                            .unwrap_or_else(|| "Off".into());
                        stat_tile(ui, p, "Server", &up_val, if self.server.is_some() { "Online" } else { "Stopped" }, tile_w);
                        let rev_val = meta.as_ref().map(|m| format!("Rev #{}", m.revision)).unwrap_or_else(|| "—".into());
                        let rev_sub = meta.as_ref().map(|m| story_coop::fmt_size(m.size as u64)).unwrap_or_default();
                        stat_tile(ui, p, "Shared Save", &rev_val, &rev_sub, tile_w);
                    });

                    ui.add_space(10.0);
                    ui.label(RichText::new("YOUR IPs (SHARE WITH FRIEND)").size(11.0).strong().color(c32(p.muted)));
                    ui.add_space(4.0);
                    if self.local_ips.is_empty() {
                        ui.label(RichText::new("No active network IPv4 detected").size(12.0).color(c32(p.faint)));
                    } else {
                        for (kind, ip) in self.local_ips.clone() {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(&kind).size(12.0).color(c32(p.muted)));
                                ui.label(RichText::new(&ip).size(12.5).strong().color(c32(p.ink)));
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui.small_button("Copy").clicked() {
                                        ui.ctx().copy_text(ip.clone());
                                        self.set_banner(c32(p.good), format!("Copied {ip} to clipboard"));
                                    }
                                });
                            });
                        }
                    }
                    ui.label(
                        RichText::new("Online friends over router port-forwarding use your Public IP (whatismyip.com).")
                            .size(11.5)
                            .color(c32(p.faint)),
                    );

                    ui.add_space(10.0);
                    ui.label(RichText::new("SERVER CONSOLE").size(11.0).strong().color(c32(p.muted)));
                    ui.add_space(4.0);
                    egui::Frame::NONE
                        .fill(c32(p.field))
                        .stroke(Stroke::new(1.0, c32(p.line)))
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(Margin::same(8))
                        .show(ui, |ui| {
                            egui::ScrollArea::vertical()
                                .max_height(190.0)
                                .stick_to_bottom(true)
                                .show(ui, |ui| {
                                    ui.set_min_width(right_w - 46.0);
                                    if let Ok(q) = self.server_logs.lock() {
                                        if q.is_empty() {
                                            ui.label(RichText::new("Start the server to see live logs...").size(11.5).color(c32(p.faint)));
                                        } else {
                                            for line in q.iter() {
                                                ui.label(RichText::new(line).monospace().size(11.0).color(c32(p.silver)));
                                            }
                                        }
                                    }
                                });
                        });
                });
            });
        });
    }

    fn draw_join_tab(&mut self, ui: &mut Ui) {
        let p = self.pal();
        let total_w = ui.available_width();
        let right_w = 340.0f32.min((total_w * 0.36).max(280.0));
        let left_w = (total_w - right_w - 18.0).max(360.0);

        ui.horizontal_top(|ui| {
            // LEFT COLUMN
            ui.vertical(|ui| {
                ui.set_width(left_w);
                ui.label(RichText::new("Join Friend's Story").size(26.0).strong().color(c32(p.ink)));
                ui.label(
                    RichText::new("Downloads your Host's exact shared savegame (SHA-256 verified), keeps your own settings, and launches the game.")
                        .size(13.5)
                        .color(c32(p.muted)),
                );
                ui.add_space(14.0);

                card(ui, p, |ui| {
                    ui.label(RichText::new("CONNECTION").size(11.5).strong().color(c32(p.accent_text)));
                    ui.add_space(8.0);
                    egui::Grid::new("join-grid").num_columns(2).spacing([14.0, 10.0]).show(ui, |ui| {
                        ui.label(RichText::new("Host IP / Domain").color(c32(p.silver)));
                        if ui
                            .add(
                                egui::TextEdit::singleline(&mut self.cfg.host_ip)
                                    .hint_text("Public IP, Radmin 26.x, Tailscale 100.x, or LAN IP")
                                    .desired_width(280.0),
                            )
                            .changed()
                        {
                            self.save_cfg();
                        }
                        ui.end_row();

                        ui.label(RichText::new("Ports (UDP / TCP)").color(c32(p.silver)));
                        ui.horizontal(|ui| {
                            let mut p_u32 = self.cfg.port as u32;
                            if ui.add(egui::DragValue::new(&mut p_u32).range(1024..=65530).prefix("UDP ")).changed() {
                                self.cfg.port = p_u32 as u16;
                                self.cfg.sync_port = self.cfg.port.saturating_add(1);
                                self.save_cfg();
                            }
                            let mut sp_u32 = self.cfg.sync_port as u32;
                            if ui.add(egui::DragValue::new(&mut sp_u32).range(1024..=65535).prefix("TCP ")).changed() {
                                self.cfg.sync_port = sp_u32 as u16;
                                self.save_cfg();
                            }
                        });
                        ui.end_row();

                        ui.label(RichText::new("Session password").color(c32(p.silver)));
                        ui.horizontal(|ui| {
                            let te = egui::TextEdit::singleline(&mut self.cfg.password)
                                .password(!self.show_password)
                                .hint_text("Leave blank if none")
                                .desired_width(220.0);
                            if ui.add(te).changed() {
                                self.save_cfg();
                            }
                            if ui.small_button(if self.show_password { "Hide" } else { "Show" }).clicked() {
                                self.show_password = !self.show_password;
                            }
                        });
                        ui.end_row();

                        ui.label(RichText::new("Your player name").color(c32(p.silver)));
                        if ui.add(egui::TextEdit::singleline(&mut self.cfg.name).desired_width(220.0)).changed() {
                            self.save_cfg();
                        }
                        ui.end_row();

                        ui.label(RichText::new("Console preset").color(c32(p.silver)));
                        ui.horizontal(|ui| {
                            if chip(ui, p, self.cfg.console == Console::SeriesS, "Xbox Series S").clicked() {
                                self.cfg.console = Console::SeriesS;
                                self.save_cfg();
                            }
                            if chip(ui, p, self.cfg.console == Console::SeriesX, "Xbox Series X").clicked() {
                                self.cfg.console = Console::SeriesX;
                                self.save_cfg();
                            }
                        });
                        ui.end_row();
                    });

                    ui.add_space(14.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        let join_lbl = if self.join_busy { "Syncing & Launching..." } else { "Download Save & Join" };
                        if ui.add_enabled(!self.join_busy, |ui: &mut Ui| pill_btn(ui, p, join_lbl, true)).clicked() {
                            self.join_host();
                        }
                        let probe_lbl = if self.probing { "Checking..." } else { "Check Host" };
                        if ui.add_enabled(!self.probing, |ui: &mut Ui| pill_btn(ui, p, probe_lbl, false)).clicked() {
                            self.start_probe();
                        }
                    });
                });

                ui.add_space(12.0);

                // Recent / Favourite Hosts table
                card(ui, p, |ui| {
                    ui.label(RichText::new("RECENT HOSTS").size(11.5).strong().color(c32(p.accent_text)));
                    ui.add_space(6.0);
                    if self.cfg.recent_hosts.is_empty() {
                        ui.label(
                            RichText::new("Connect to or check a Host to save them here for 1-click rejoining.")
                                .size(12.5)
                                .color(c32(p.faint)),
                        );
                    } else {
                        let mut pick: Option<usize> = None;
                        let mut toggle_fav: Option<usize> = None;
                        let mut remove: Option<usize> = None;
                        for (i, h) in self.cfg.recent_hosts.iter().enumerate() {
                            let selected = h.ip == self.cfg.host_ip && h.port == self.cfg.port;
                            egui::Frame::NONE
                                .fill(if selected { c32(p.selection) } else { c32(p.field) })
                                .stroke(Stroke::new(1.0, if selected { c32(p.accent) } else { c32(p.line) }))
                                .corner_radius(CornerRadius::same(6))
                                .inner_margin(Margin::symmetric(10, 7))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        let star = if h.favourite { "★" } else { "☆" };
                                        let star_col = if h.favourite { c32(p.neon) } else { c32(p.faint) };
                                        if ui.add(egui::Button::new(RichText::new(star).color(star_col)).frame(false)).clicked() {
                                            toggle_fav = Some(i);
                                        }
                                        let label = if h.label.is_empty() {
                                            format!("{}:{}", h.ip, h.port)
                                        } else {
                                            format!("{}  ({}:{})", h.label, h.ip, h.port)
                                        };
                                        if ui
                                            .add(egui::Button::new(RichText::new(label).color(c32(p.ink))).frame(false))
                                            .clicked()
                                        {
                                            pick = Some(i);
                                        }
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            if ui.small_button("×").clicked() {
                                                remove = Some(i);
                                            }
                                            ui.label(
                                                RichText::new(format!("TCP {}", h.sync_port))
                                                    .size(11.5)
                                                    .color(c32(p.muted)),
                                            );
                                        });
                                    });
                                });
                            ui.add_space(4.0);
                        }
                        if let Some(i) = pick {
                            let h = self.cfg.recent_hosts[i].clone();
                            self.cfg.host_ip = h.ip;
                            self.cfg.port = h.port;
                            self.cfg.sync_port = h.sync_port;
                            self.save_cfg();
                            self.start_probe();
                        }
                        if let Some(i) = toggle_fav {
                            self.cfg.recent_hosts[i].favourite = !self.cfg.recent_hosts[i].favourite;
                            self.cfg.recent_hosts.sort_by_key(|h| !h.favourite);
                            self.save_cfg();
                        }
                        if let Some(i) = remove {
                            self.cfg.recent_hosts.remove(i);
                            self.save_cfg();
                        }
                    }
                });
            });

            ui.add_space(14.0);

            // RIGHT HOST STATUS SIDEBAR
            ui.vertical(|ui| {
                ui.set_width(right_w);
                card(ui, p, |ui| {
                    ui.label(RichText::new("HOST STATUS").size(11.5).strong().color(c32(p.accent_text)));
                    ui.add_space(6.0);
                    let tile_w = (right_w - 36.0) / 2.0;
                    match &self.probe_result {
                        None => {
                            ui.label(RichText::new("Not checked yet").size(16.0).strong().color(c32(p.ink)));
                            ui.label(
                                RichText::new("Click 'Check Host' to verify reachability and preview the Host's active shared save.")
                                    .size(12.5)
                                    .color(c32(p.muted)),
                            );
                        }
                        Some(Err(e)) => {
                            ui.label(RichText::new("Host unreachable").size(16.0).strong().color(c32(p.bad)));
                            ui.add_space(4.0);
                            ui.label(RichText::new(e).size(12.5).color(c32(p.silver)));
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new("Make sure the Host clicked Start Server / Host & Play and TCP save-sync port is forwarded.")
                                    .size(11.5)
                                    .color(c32(p.faint)),
                            );
                        }
                        Some(Ok(res)) => {
                            ui.label(RichText::new(&res.meta.title).size(18.0).strong().color(c32(p.ink)));
                            ui.label(
                                RichText::new(format!("Hosted at {}:{}", self.cfg.host_ip, self.cfg.port))
                                    .size(12.0)
                                    .color(c32(p.muted)),
                            );
                            ui.add_space(10.0);
                            ui.horizontal(|ui| {
                                stat_tile(ui, p, "Ping", &format!("{} ms", res.ping_ms), "Save Sync TCP", tile_w);
                                stat_tile(
                                    ui,
                                    p,
                                    "Shared Save",
                                    &format!("Rev #{}", res.meta.revision),
                                    &story_coop::fmt_size(res.meta.size as u64),
                                    tile_w,
                                );
                            });
                            ui.add_space(8.0);
                            let host_ch = if res.meta.host_character.eq_ignore_ascii_case("lucia") {
                                "Lucia"
                            } else {
                                "Jason"
                            };
                            let my_ch = if host_ch == "Jason" { "Lucia" } else { "Jason" };
                            ui.horizontal(|ui| {
                                stat_tile(ui, p, "Host plays", host_ch, "Story Host", tile_w);
                                stat_tile(ui, p, "You play", my_ch, "Auto-switched", tile_w);
                            });
                            ui.add_space(8.0);
                            let short_sha: String = res.meta.sha256.chars().take(16).collect();
                            ui.label(RichText::new(format!("SHA-256: {short_sha}...")).monospace().size(11.5).color(c32(p.faint)));
                        }
                    }
                });
            });
        });
    }

    fn draw_saves_tab(&mut self, ui: &mut Ui) {
        let p = self.pal();
        let total_w = ui.available_width();
        let right_w = 340.0f32.min((total_w * 0.36).max(280.0));
        let left_w = (total_w - right_w - 18.0).max(380.0);

        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("Saves & Campaigns").size(26.0).strong().color(c32(p.ink)));
                ui.label(
                    RichText::new("Choose ANY personal GTA VI save slot, co-op campaign, rolling backup, or external ZIP as your Host savegame.")
                        .size(13.5)
                        .color(c32(p.muted)),
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if pill_btn(ui, p, "Refresh", false).clicked() {
                    self.refresh_catalog();
                }
                if pill_btn(ui, p, "Import .zip...", false).clicked() {
                    if let Some(path) = rfd::FileDialog::new().add_filter("Save ZIP", &["zip"]).pick_file() {
                        let label = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "Custom ZIP".into());
                        self.cfg.selected_save = SelectedSave::ZipFile { path, label: label.clone() };
                        self.save_cfg();
                        self.set_banner(c32(p.good), format!("Selected '{label}' as Host savegame!"));
                    }
                }
                if pill_btn(ui, p, "Pick Save Folder...", false).clicked() {
                    if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                        if let Some(user_dir) = revived_launcher::saves::find_user(&folder) {
                            let label = folder.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "Custom Folder".into());
                            self.cfg.selected_save = SelectedSave::PersonalAll { user_dir, label: label.clone() };
                            self.save_cfg();
                            self.set_banner(c32(p.good), format!("Selected save folder '{label}' as Host savegame!"));
                        } else {
                            self.set_banner(c32(p.bad), "That folder did not contain a 0009000000000001 save folder.");
                        }
                    }
                }
            });
        });

        ui.add_space(10.0);

        // Filter chips + Search bar (matches screenshot!)
        ui.horizontal_wrapped(|ui| {
            let n_all = self.catalog.len();
            let n_pers = self.catalog.iter().filter(|c| c.category == SaveCategory::Personal).count();
            let n_camp = self
                .catalog
                .iter()
                .filter(|c| matches!(c.category, SaveCategory::ActiveCoop | SaveCategory::Campaign))
                .count();
            let n_bak = self.catalog.iter().filter(|c| c.category == SaveCategory::Backup).count();

            if chip(ui, p, self.save_filter == SaveFilter::All, &format!("All  {n_all}")).clicked() {
                self.save_filter = SaveFilter::All;
            }
            if chip(ui, p, self.save_filter == SaveFilter::Personal, &format!("My Personal Saves  {n_pers}")).clicked() {
                self.save_filter = SaveFilter::Personal;
            }
            if chip(ui, p, self.save_filter == SaveFilter::Campaigns, &format!("Co-op Campaigns  {n_camp}")).clicked() {
                self.save_filter = SaveFilter::Campaigns;
            }
            if chip(ui, p, self.save_filter == SaveFilter::Backups, &format!("Backups  {n_bak}")).clicked() {
                self.save_filter = SaveFilter::Backups;
            }
            ui.add_space(8.0);
            ui.add(
                egui::TextEdit::singleline(&mut self.save_search)
                    .hint_text("Search missions, slots...")
                    .desired_width(210.0),
            );
        });

        ui.add_space(10.0);

        let q = self.save_search.to_lowercase();
        let visible: Vec<usize> = self
            .catalog
            .iter()
            .enumerate()
            .filter(|(_, item)| {
                let cat_ok = match self.save_filter {
                    SaveFilter::All => true,
                    SaveFilter::Personal => item.category == SaveCategory::Personal,
                    SaveFilter::Campaigns => matches!(item.category, SaveCategory::ActiveCoop | SaveCategory::Campaign),
                    SaveFilter::Backups => item.category == SaveCategory::Backup,
                };
                cat_ok
                    && (q.is_empty()
                        || item.title.to_lowercase().contains(&q)
                        || item.subtitle.to_lowercase().contains(&q)
                        || item.slot_info.to_lowercase().contains(&q))
            })
            .map(|(i, _)| i)
            .collect();

        ui.horizontal_top(|ui| {
            // LEFT SAVE TABLE
            ui.vertical(|ui| {
                ui.set_width(left_w);
                card(ui, p, |ui| {
                    // Header row
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("SAVEGAME / MISSION").size(11.0).strong().color(c32(p.faint)));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(RichText::new("UPDATED · SIZE · SLOT").size(11.0).strong().color(c32(p.faint)));
                        });
                    });
                    ui.separator();

                    egui::ScrollArea::vertical().max_height(370.0).show(ui, |ui| {
                        if visible.is_empty() {
                            ui.add_space(12.0);
                            ui.label(
                                RichText::new("No matching saves found. Set your LarpCity folder in Settings or click 'Import .zip...'.")
                                    .color(c32(p.muted)),
                            );
                        } else {
                            for idx in visible {
                                let item = self.catalog[idx].clone();
                                let is_active = item.selection == self.cfg.selected_save;
                                let is_preview = self.preview_save_idx == Some(idx);

                                let fill = if is_active {
                                    c32(p.selection)
                                } else if is_preview {
                                    c32(p.hover)
                                } else {
                                    c32(p.card)
                                };
                                let stroke = if is_active {
                                    Stroke::new(1.2, c32(p.neon))
                                } else if is_preview {
                                    Stroke::new(1.0, c32(p.accent))
                                } else {
                                    Stroke::new(1.0, c32(p.line))
                                };

                                let resp = egui::Frame::NONE
                                    .fill(fill)
                                    .stroke(stroke)
                                    .corner_radius(CornerRadius::same(6))
                                    .inner_margin(Margin::symmetric(12, 9))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            let star = if is_active { "★" } else { "☆" };
                                            let star_col = if is_active { c32(p.neon) } else { c32(p.faint) };
                                            ui.label(RichText::new(star).size(15.0).color(star_col));
                                            ui.vertical(|ui| {
                                                ui.label(RichText::new(&item.title).size(14.5).strong().color(c32(p.ink)));
                                                ui.label(RichText::new(&item.subtitle).size(11.5).color(c32(p.muted)));
                                            });
                                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                                ui.label(
                                                    RichText::new(story_coop::fmt_time(item.modified))
                                                        .size(11.5)
                                                        .color(c32(p.muted)),
                                                );
                                                ui.label(RichText::new("·").color(c32(p.faint)));
                                                ui.label(
                                                    RichText::new(story_coop::fmt_size(item.size_bytes))
                                                        .size(11.5)
                                                        .color(c32(p.silver)),
                                                );
                                                ui.label(RichText::new("·").color(c32(p.faint)));
                                                ui.label(
                                                    RichText::new(&item.slot_info)
                                                        .size(12.0)
                                                        .strong()
                                                        .color(c32(p.accent_text)),
                                                );
                                            });
                                        });
                                    })
                                    .response
                                    .interact(Sense::click())
                                    .on_hover_cursor(egui::CursorIcon::PointingHand);

                                if resp.clicked() {
                                    self.preview_save_idx = Some(idx);
                                }
                                if resp.double_clicked() {
                                    self.cfg.selected_save = item.selection.clone();
                                    self.save_cfg();
                                    self.set_banner(c32(p.good), format!("Selected '{}' as Host savegame!", item.title));
                                }
                                ui.add_space(5.0);
                            }
                        }
                    });
                });
            });

            ui.add_space(14.0);

            // RIGHT SAVE DETAILS & CAMPAIGN TOOLS
            ui.vertical(|ui| {
                ui.set_width(right_w);
                card(ui, p, |ui| {
                    ui.label(RichText::new("SAVE DETAILS").size(11.5).strong().color(c32(p.accent_text)));
                    ui.add_space(6.0);
                    if let Some(item) = self.preview_save_idx.and_then(|i| self.catalog.get(i)).cloned() {
                        ui.label(RichText::new(&item.title).size(18.0).strong().color(c32(p.ink)));
                        ui.label(RichText::new(&item.subtitle).size(12.0).color(c32(p.muted)));
                        ui.add_space(8.0);
                        ui.label(RichText::new("SLOTS INSIDE").size(11.0).strong().color(c32(p.muted)));
                        for s in item.slot_summaries.iter().take(6) {
                            ui.label(RichText::new(format!("• {s}")).size(12.5).color(c32(p.silver)));
                        }
                        if item.slot_summaries.is_empty() {
                            ui.label(RichText::new("• Standard GTA VI save container").size(12.0).color(c32(p.faint)));
                        }
                        ui.add_space(10.0);
                        let is_selected = item.selection == self.cfg.selected_save;
                        let btn_lbl = if is_selected { "Selected as Host Save ✓" } else { "Select as Host Save" };
                        if pill_btn(ui, p, btn_lbl, !is_selected).clicked() {
                            self.cfg.selected_save = item.selection.clone();
                            self.save_cfg();
                            self.set_banner(
                                c32(p.good),
                                format!("Selected '{}' — go to Host tab and click Host & Play!", item.title),
                            );
                        }
                        if self.has_server_exe && self.server.is_some() {
                            ui.add_space(6.0);
                            if pill_btn(ui, p, "Switch Now & Restart Server", false).clicked() {
                                self.cfg.selected_save = item.selection.clone();
                                self.save_cfg();
                                match self.start_or_restart_server(true) {
                                    Ok((_, t)) => self.set_banner(c32(p.good), format!("Switched active save to '{t}' and restarted server!")),
                                    Err(e) => self.set_banner(c32(p.bad), e),
                                }
                            }
                        }
                    } else {
                        ui.label(RichText::new("Select a save on the left to inspect its slots.").color(c32(p.muted)));
                    }
                });

                ui.add_space(12.0);

                // Campaign Snapshot & Solo Restore card
                card(ui, p, |ui| {
                    ui.label(RichText::new("CAMPAIGN & SOLO TOOLS").size(11.5).strong().color(c32(p.accent_text)));
                    ui.add_space(6.0);
                    ui.label(RichText::new("Snapshot active co-op progress as a named campaign:").size(12.0).color(c32(p.muted)));
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.snapshot_name)
                                .hint_text("e.g. chapter-2-lucia")
                                .desired_width(175.0),
                        );
                        if ui.button("Snapshot").clicked() {
                            let name = self.snapshot_name.clone();
                            match story_coop::snapshot_current_to_campaign(&self.kit_dir, &name) {
                                Ok(dst) => {
                                    self.snapshot_name.clear();
                                    self.refresh_catalog();
                                    self.set_banner(
                                        c32(p.good),
                                        format!("Saved campaign snapshot: {}", dst.file_name().unwrap_or_default().to_string_lossy()),
                                    );
                                }
                                Err(e) => self.set_banner(c32(p.bad), format!("Snapshot failed: {e}")),
                            }
                        }
                    });
                    ui.add_space(10.0);
                    ui.separator();
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new("Want to play solo again? Restores your personal saves and disables story-coop.dll:")
                            .size(12.0)
                            .color(c32(p.muted)),
                    );
                    ui.add_space(6.0);
                    if pill_btn(ui, p, "Restore Personal Saves (Solo)", false).clicked() {
                        match story_coop::restore_personal_saves(&self.cfg.larp_root) {
                            Ok(bak) => {
                                self.refresh_catalog();
                                self.set_banner(
                                    c32(p.good),
                                    format!("Personal saves restored from {} and story-coop.dll disabled!", bak.display()),
                                );
                            }
                            Err(e) => self.set_banner(c32(p.warn), format!("{e}")),
                        }
                    }
                });
            });
        });
    }

    fn draw_settings_tab(&mut self, ui: &mut Ui) {
        let p = self.pal();
        ui.label(RichText::new("Settings").size(26.0).strong().color(c32(p.ink)));
        ui.add_space(12.0);

        card(ui, p, |ui| {
            ui.label(
                RichText::new("RUNTIME INSTALL (LarpCity / larp-more-better / VODKA / Nerr / Bandaid)")
                    .size(11.5)
                    .strong()
                    .color(c32(p.accent_text)),
            );
            ui.add_space(6.0);
            let mut larp_str = self.cfg.larp_root.to_string_lossy().into_owned();
            ui.horizontal(|ui| {
                if ui.add(egui::TextEdit::singleline(&mut larp_str).desired_width(440.0)).changed() {
                    let typed = PathBuf::from(larp_str.trim());
                    self.cfg.larp_root = larp::root_of(&typed);
                    self.save_cfg();
                    self.refresh_catalog();
                }
                if pill_btn(ui, p, "Browse...", false).clicked() {
                    if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                        self.cfg.larp_root = larp::root_of(&dir);
                        self.save_cfg();
                        self.refresh_catalog();
                    }
                }
                if pill_btn(ui, p, "Auto-Detect", false).clicked() {
                    if let Some(found) = story_coop::detect_larp_root() {
                        self.cfg.larp_root = found;
                        self.save_cfg();
                        self.refresh_catalog();
                        self.set_banner(
                            c32(p.good),
                            format!("Found {} at {}", self.larp_check.runtime.label(), self.cfg.larp_root.display()),
                        );
                    } else {
                        self.set_banner(c32(p.warn), "Could not auto-detect a runtime folder; click Browse.");
                    }
                }
            });
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                check_pill(ui, p, self.larp_check.is_larp(), self.larp_check.runtime.label());
                check_pill(ui, p, self.larp_check.has_exe, self.larp_check.runtime.exe_label());
                check_pill(ui, p, self.larp_check.game_ok, "game_scarlett_master.exe");
                check_pill(ui, p, self.kit_dir.join("mods").join("story-coop.dll").is_file(), "mods\\story-coop.dll");
                check_pill(ui, p, self.has_server_exe, "story-coop-server.exe");
            });
            if self.larp_check.is_larp() && self.larp_check.runtime == larp::RuntimeKind::Bandaid {
                ui.add_space(6.0);
                ui.label(
                    RichText::new("Bandaid detected — Story Co-op launches bandaid.exe directly and loads story-coop.dll via LARP_MFG_UNLOCKER_DLL.")
                        .size(12.0)
                        .color(c32(p.muted)),
                );
            }
        });

        ui.add_space(12.0);

        card(ui, p, |ui| {
            ui.label(RichText::new("APPEARANCE & THEMES").size(11.5).strong().color(c32(p.accent_text)));
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                for (id, label, pal) in THEMES {
                    let on = self.cfg.theme == id;
                    let resp = egui::Frame::NONE
                        .fill(if on { c32(p.selection) } else { c32(p.field) })
                        .stroke(Stroke::new(if on { 1.5 } else { 1.0 }, if on { c32(p.neon) } else { c32(p.edge) }))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                let (r, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                                ui.painter().rect_filled(r, CornerRadius::same(4), c32(pal.page));
                                ui.painter().circle_filled(r.center(), 4.5, c32(pal.neon));
                                ui.label(RichText::new(label).size(13.5).color(c32(p.ink)));
                            });
                        })
                        .response
                        .interact(Sense::click())
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    if resp.clicked() {
                        self.cfg.theme = id.to_string();
                        theme::set(id);
                        self.save_cfg();
                    }
                }
            });
        });

        ui.add_space(12.0);

        card(ui, p, |ui| {
            ui.label(RichText::new("SERVER & FIREWALL").size(11.5).strong().color(c32(p.accent_text)));
            ui.add_space(6.0);
            if ui
                .checkbox(&mut self.cfg.keep_server_on_exit, "Keep Story Co-op Server running if this launcher window closes")
                .changed()
            {
                self.save_cfg();
            }
            ui.add_space(8.0);
            let fw_cmd = format!(
                "New-NetFirewallRule -DisplayName 'StoryCoop-Game' -Direction Inbound -Protocol UDP -LocalPort {} -Action Allow; \
                 New-NetFirewallRule -DisplayName 'StoryCoop-SaveSync' -Direction Inbound -Protocol TCP -LocalPort {} -Action Allow",
                self.cfg.port, self.cfg.sync_port
            );
            ui.horizontal(|ui| {
                ui.label(RichText::new("Windows Firewall rules (run once in Admin PowerShell if friend can't connect):").size(12.0).color(c32(p.muted)));
                if ui.small_button("Copy PowerShell Command").clicked() {
                    ui.ctx().copy_text(fw_cmd);
                    self.set_banner(c32(p.good), "Copied Windows Firewall commands to clipboard!");
                }
            });
        });
    }

    fn draw_info_tab(&mut self, ui: &mut Ui) {
        let p = self.pal();
        ui.label(RichText::new("How Story Mode Co-op Works").size(26.0).strong().color(c32(p.ink)));
        ui.add_space(10.0);

        card(ui, p, |ui| {
            ui.label(RichText::new("IN-GAME CONTROLS (F8 -> STORY CO-OP)").size(11.5).strong().color(c32(p.accent_text)));
            ui.add_space(6.0);
            for (k, v) in [
                ("F8 -> Story Co-op", "Open co-op menu (Reunite, Pass Story Host, Stealth Wingman, Mission Lock, Sync Save)."),
                ("Reunite with Partner", "Teleports into Partner's car or safely beside them (collision-streamed, never falls through map)."),
                ("/passhost  (Pass the Torch)", "Autosaves, uploads latest shared save, and hands Story Host to your Partner for Lucia-only missions!"),
                ("/stealth  (Stealth Wingman)", "Makes your puppet translucent & non-colliding on Host so you can watch/assist solo stealth missions safely."),
                ("/swap  &  /roles", "Swap Jason <-> Lucia anytime, or check who is currently Story Host."),
            ] {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(k).strong().color(c32(p.accent_text)));
                    ui.label(RichText::new("—").color(c32(p.faint)));
                    ui.label(RichText::new(v).color(c32(p.silver)));
                });
                ui.add_space(4.0);
            }
        });

        ui.add_space(12.0);

        card(ui, p, |ui| {
            ui.label(RichText::new("SOLO JASON / LUCIA MISSIONS & ROAMING").size(11.5).strong().color(c32(p.accent_text)));
            ui.add_space(6.0);
            ui.label(
                RichText::new(
                    "• Play Together: Stay within 160 m of Story Host — mission vehicles & enemies sync up to 350 m with top priority. Toggle Stealth Wingman for stealth missions.\n\
                     • Roam & Rob Stores: Drive > 220 m away from Story Host — hybrid area authority hands your local Vice City block to you so traffic, pedestrians, and unscripted store robberies work natively while story mission markers stay safely locked.\n\
                     • Lucia-Only Missions: Finish the current mission, click 'Pass Story Host' (/passhost) — your friend becomes Story Host on the exact same shared save and leads Lucia's mission natively!\n\
                     • Port Forwarding: Forward UDP 7777 (game sync) and TCP 7778 (shared save sync) to the Host PC, or connect via Radmin VPN / Tailscale."
                )
                .size(13.0)
                .color(c32(p.silver)),
            );
        });
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll_background();
        self.apply_theme(&ctx);

        if self.server.is_some() || self.probing || self.join_busy {
            ctx.request_repaint_after(Duration::from_millis(200));
        }

        self.top_bar(ui);

        let p = self.pal();
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(c32(p.page)).inner_margin(Margin::symmetric(22, 16)))
            .show(ui, |ui| {
                self.draw_banner(ui);
                egui::ScrollArea::vertical().show(ui, |ui| match self.tab {
                    Tab::Host => self.draw_host_tab(ui),
                    Tab::Join => self.draw_join_tab(ui),
                    Tab::Saves => self.draw_saves_tab(ui),
                    Tab::Settings => self.draw_settings_tab(ui),
                    Tab::Info => self.draw_info_tab(ui),
                });
            });
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.save_cfg();
        if !self.cfg.keep_server_on_exit {
            self.stop_server();
        }
    }
}

fn find_selected_index(catalog: &[SaveCatalogItem], sel: &SelectedSave) -> Option<usize> {
    catalog.iter().position(|c| &c.selection == sel)
}

// ---------- Styled UI Primitives (matching ReVIvedMP 3.0) ----------

fn card(ui: &mut Ui, p: &Palette, add_contents: impl FnOnce(&mut Ui)) {
    egui::Frame::NONE
        .fill(c32(p.card))
        .stroke(Stroke::new(1.0, c32(p.line)))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(14))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            add_contents(ui);
        });
}

fn nav_tab(ui: &mut Ui, p: &Palette, active: bool, label: &str) -> egui::Response {
    let galley = ui.painter().layout_no_wrap(label.to_string(), FontId::proportional(14.0), c32(p.ink));
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(galley.size().x + 28.0, 34.0), Sense::click());
    let painter = ui.painter();
    let fill = if active {
        c32(p.selection)
    } else if resp.hovered() {
        c32(p.hover)
    } else {
        Color32::TRANSPARENT
    };
    painter.rect_filled(rect, CornerRadius::same(6), fill);
    if active {
        let bar = egui::Rect::from_min_max(
            egui::pos2(rect.left() + 6.0, rect.bottom() - 2.0),
            egui::pos2(rect.right() - 6.0, rect.bottom()),
        );
        painter.rect_filled(bar, CornerRadius::same(1), c32(p.neon));
    }
    let tc = if active || resp.hovered() { c32(p.ink) } else { c32(p.muted) };
    painter.galley(rect.center() - galley.size() / 2.0, galley, tc);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn chip(ui: &mut Ui, p: &Palette, on: bool, label: &str) -> egui::Response {
    let galley = ui.painter().layout_no_wrap(label.to_string(), FontId::proportional(13.0), c32(p.ink));
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(galley.size().x + 22.0, 30.0), Sense::click());
    let painter = ui.painter();
    let (fill, stroke, tc) = if on {
        (c32(p.selection), c32(p.accent_text), c32(p.ink))
    } else if resp.hovered() {
        (c32(p.hover), c32(p.accent), c32(p.silver))
    } else {
        (c32(p.page), c32(p.edge), c32(p.silver))
    };
    painter.rect_filled(rect, CornerRadius::same(15), fill);
    painter.rect_stroke(rect, CornerRadius::same(15), Stroke::new(1.0, stroke), StrokeKind::Inside);
    painter.galley(rect.center() - galley.size() / 2.0, galley, tc);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn pill_btn(ui: &mut Ui, p: &Palette, label: &str, primary: bool) -> egui::Response {
    let galley = ui.painter().layout_no_wrap(label.to_string(), FontId::proportional(14.0), c32(p.ink));
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(galley.size().x + 28.0, 34.0), Sense::click());
    let painter = ui.painter();
    let (fill, stroke) = match (primary, resp.hovered()) {
        (true, true) => (c32(p.fill_hover), Stroke::NONE),
        (true, false) => (c32(p.fill), Stroke::NONE),
        (false, true) => (c32(p.hover), Stroke::new(1.0, c32(p.accent))),
        (false, false) => (c32(p.raised), Stroke::new(1.0, c32(p.edge))),
    };
    painter.rect_filled(rect, CornerRadius::same(6), fill);
    if stroke != Stroke::NONE {
        painter.rect_stroke(rect, CornerRadius::same(6), stroke, StrokeKind::Inside);
    }
    let tc = if primary && p.light { Color32::WHITE } else { c32(p.ink) };
    painter.galley(rect.center() - galley.size() / 2.0, galley, tc);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn badge(ui: &mut Ui, p: &Palette, label: &str) {
    egui::Frame::NONE
        .fill(c32(p.selection))
        .stroke(Stroke::new(1.0, c32(p.accent)))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(7, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(label).size(11.0).strong().color(c32(p.accent_text)));
        });
}

fn check_pill(ui: &mut Ui, p: &Palette, ok: bool, label: &str) {
    let col = if ok { c32(p.good) } else { c32(p.bad) };
    let mark = if ok { "✓" } else { "✕" };
    egui::Frame::NONE
        .fill(c32(p.field))
        .stroke(Stroke::new(1.0, col))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(10, 4))
        .show(ui, |ui| {
            ui.label(RichText::new(format!("{mark} {label}")).size(12.0).color(col));
        });
}

fn stat_tile(ui: &mut Ui, p: &Palette, label: &str, big: &str, small: &str, w: f32) {
    egui::Frame::NONE
        .fill(c32(p.field))
        .stroke(Stroke::new(1.0, c32(p.line)))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(11, 9))
        .show(ui, |ui| {
            ui.set_width((w - 24.0).max(90.0));
            ui.vertical(|ui| {
                ui.label(RichText::new(label).size(11.5).color(c32(p.muted)));
                ui.label(RichText::new(big).size(18.5).strong().color(c32(p.ink)));
                if !small.is_empty() {
                    ui.label(RichText::new(small).size(11.0).color(c32(p.faint)));
                }
            });
        });
}

fn load_icon() -> Option<egui::IconData> {
    let img = image::load_from_memory(PALM_PNG).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    Some(egui::IconData { rgba: img.into_raw(), width: w, height: h })
}

fn main() -> eframe::Result {
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("GTA VI Story Co-op Launcher")
        .with_inner_size([1120.0, 700.0])
        .with_min_inner_size([860.0, 560.0]);
    if let Some(icon) = load_icon() {
        viewport = viewport.with_icon(icon);
    }
    let opts = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native(
        "GTA VI Story Co-op Launcher",
        opts,
        Box::new(|cc| Ok(Box::new(App::new(cc)))),
    )
}
