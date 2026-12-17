//! First run and the AI provider settings.
//!
//! Onboarding is four short steps on the Paper Field layout: hello, pick a brain (provider,
//! key, model; checked live), a voice check where the character listens with you, and a
//! last screen with things to say. The provider form is shared with Settings.

use crate::agent::Event;
use crate::motion::{self, Feel};
use crate::ui::{self, icon, Btn};
use crate::{kid, App, Mood, Page, TOP_H};
use bj_brain::providers::{self, secrets, Check, ProviderConfig, PROVIDERS};
use eframe::egui::{self, CornerRadius, Pos2, Rect, Sense, Stroke, Vec2};
use std::sync::atomic::Ordering;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

/// Providers shown before "More".
const FEATURED: [&str; 3] = ["anthropic", "openai", "ollama"];

#[derive(Default)]
pub enum Status {
    #[default]
    Idle,
    Checking,
    Connected { models: usize, at: Instant },
    Failed { msg: String, at: Instant },
}

/// The provider being set up (onboarding or Settings). Changes take effect once the check passes.
#[derive(Default)]
pub struct ProviderForm {
    pub provider: String,
    /// A key typed here; saved to the credential store only after it works.
    pub key: String,
    /// A key is already stored (or set in `.env`) for this provider.
    pub has_key: bool,
    pub key_from_env: bool,
    pub model: String,
    pub base_url: String,
    pub models: Vec<String>,
    pub status: Status,
    pub more: bool,
    /// Show the key field even though a key is stored ("Replace").
    pub replacing: bool,
    rx: Option<Receiver<(ProviderConfig, anyhow::Result<Check>)>>,
}

impl ProviderForm {
    /// Start from what the app uses now (its settings, else `.env`).
    pub fn from_settings(provider: &str, model: &str, base_url: &str) -> ProviderForm {
        let mut f = ProviderForm::default();
        let env_provider = {
            bj_brain::load_dotenv();
            let p = std::env::var("BJ_PROVIDER").unwrap_or_default().to_lowercase();
            if p.is_empty() && std::env::var("ANTHROPIC_API_KEY").is_ok() { "anthropic".to_string() } else { p }
        };
        let id = if !provider.is_empty() { provider.to_string() } else { env_provider };
        f.select(if providers::info(&id).is_some() { &id } else { "" });
        if !model.is_empty() {
            f.model = model.to_string();
        }
        if !base_url.is_empty() {
            f.base_url = base_url.to_string();
        }
        f.more = !FEATURED.contains(&f.provider.as_str()) && !f.provider.is_empty();
        f
    }

    fn select(&mut self, id: &str) {
        self.provider = id.to_string();
        self.key.clear();
        self.replacing = false;
        self.models.clear();
        self.status = Status::Idle;
        self.rx = None;
        let Some(info) = providers::info(id) else {
            self.has_key = false;
            return;
        };
        self.model = info.default_model.to_string();
        self.base_url = if info.local || id == "custom" { info.base.to_string() } else { String::new() };
        self.key_from_env = !info.env_key.is_empty() && {
            bj_brain::load_dotenv();
            std::env::var(info.env_key).map(|k| !k.is_empty()).unwrap_or(false)
        };
        self.has_key = secrets::get(id).is_some() || self.key_from_env;
    }

    pub fn config(&self) -> ProviderConfig {
        ProviderConfig {
            provider: self.provider.clone(),
            model: self.model.clone(),
            base_url: self.base_url.clone(),
            key: (!self.key.trim().is_empty()).then(|| self.key.trim().to_string()),
        }
    }

    pub fn connected(&self) -> bool {
        matches!(self.status, Status::Connected { .. })
    }

    fn start_check(&mut self, ctx: &egui::Context) {
        let cfg = self.config();
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let r = providers::check(&cfg);
            let _ = tx.send((cfg, r));
            ctx.request_repaint();
        });
        self.rx = Some(rx);
        self.status = Status::Checking;
    }

    /// The check's result, once: Some(config to use) when it passed.
    fn poll(&mut self) -> Option<ProviderConfig> {
        let (cfg, r) = self.rx.as_ref()?.try_recv().ok()?;
        self.rx = None;
        match r {
            Ok(c) => {
                if let Some(k) = cfg.key.as_deref() {
                    if let Err(e) = secrets::set(&cfg.provider, k) {
                        self.status = Status::Failed { msg: format!("{e:#}"), at: Instant::now() };
                        return None;
                    }
                    self.has_key = true;
                    self.key.clear();
                    self.replacing = false;
                }
                self.models = c.models;
                if self.model.is_empty() || (!self.models.is_empty() && !self.models.contains(&self.model)) {
                    let info = providers::info(&cfg.provider);
                    let preferred = info.map(|i| i.default_model).filter(|m| self.models.iter().any(|x| x == m));
                    self.model = preferred.map(String::from).or_else(|| self.models.first().cloned()).unwrap_or_default();
                }
                self.status = Status::Connected { models: self.models.len(), at: Instant::now() };
                Some(ProviderConfig { model: self.model.clone(), key: None, ..cfg })
            }
            Err(e) => {
                self.status = Status::Failed { msg: format!("{e:#}"), at: Instant::now() };
                None
            }
        }
    }
}

/// Onboarding steps.
const STEPS: usize = 4;

impl App {
    /// The provider form: cards, key, endpoint, model and the live check. Returns true when a
    /// working provider was just committed.
    pub(crate) fn provider_panel(&mut self, ui: &mut egui::Ui, compact: bool) -> bool {
        let t = self.theme.clone();
        let ctx = ui.ctx().clone();
        let mut committed = false;
        if let Some(cfg) = self.form.poll() {
            self.commit_provider(&cfg);
            committed = true;
        }

        // Cards.
        let shown: Vec<&providers::ProviderInfo> = PROVIDERS.iter().filter(|p| self.form.more || FEATURED.contains(&p.id)).collect();
        let cols = if ui.available_width() > 640.0 { 3 } else { 2 };
        let gap = 10.0;
        let card_w = (ui.available_width() - gap * (cols as f32 - 1.0)) / cols as f32;
        let card_h = if compact { 74.0 } else { 86.0 };
        let rows = shown.len().div_ceil(cols);
        let (area, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), rows as f32 * (card_h + gap) - gap), Sense::hover());
        let mut pick = None;
        for (i, p) in shown.iter().enumerate() {
            let r = Rect::from_min_size(area.min + Vec2::new((i % cols) as f32 * (card_w + gap), (i / cols) as f32 * (card_h + gap)), Vec2::new(card_w, card_h));
            let badge = match p.id {
                "anthropic" => "RECOMMENDED",
                _ if p.local => "FREE · PRIVATE",
                _ => "",
            };
            if ui::choice_card(ui, r, p.name, p.blurb, badge, self.form.provider == p.id, &t, p.id).clicked() && self.form.provider != p.id {
                pick = Some(p.id);
            }
        }
        if let Some(id) = pick {
            self.form.select(id);
            // Local servers need no key: look for them right away.
            if providers::info(id).is_some_and(|i| i.local) {
                self.form.start_check(&ctx);
            }
        }
        ui.add_space(6.0);
        if !self.form.more && ui::link(ui, "More providers: LM Studio, OpenRouter, Gemini, Groq, DeepSeek, any OpenAI-compatible", &t).clicked() {
            self.form.more = true;
        }
        let Some(info) = providers::info(&self.form.provider) else { return committed };
        ui.add_space(14.0);

        // Key.
        if info.keyed || info.id == "custom" {
            ui.horizontal(|ui| {
                ui::label_caps(ui, &format!("{} API key", info.name), &t);
                if !info.get_url.is_empty() {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui::link(ui, "Get a key", &t).on_hover_text(info.get_url).clicked() {
                            open_url(info.get_url);
                        }
                    });
                }
            });
            ui.add_space(4.0);
            if self.form.has_key && !self.form.replacing {
                ui.horizontal(|ui| {
                    let where_ = if self.form.key_from_env && secrets::get(info.id).is_none() { "from .env".to_string() } else { format!("saved in {}", secrets::store_name()) };
                    ui.label(egui::RichText::new("••••••••••••").font(ui::mono_font(14.0)).color(t.ink));
                    ui.label(egui::RichText::new(where_).size(12.5).color(t.muted));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if secrets::get(info.id).is_some() && ui::link(ui, "Remove", &t).clicked() {
                            let _ = secrets::delete(info.id);
                            self.form.has_key = self.form.key_from_env;
                            self.form.status = Status::Idle;
                        }
                        if ui::link(ui, "Replace", &t).clicked() {
                            self.form.replacing = true;
                        }
                    });
                });
            } else {
                let hint = match info.id {
                    "anthropic" => "sk-ant-…",
                    "custom" => "Key, if the endpoint needs one",
                    _ => "Paste your key",
                };
                let r = ui::text_field(ui, &mut self.form.key, hint, true, "api-key", &t);
                if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !self.form.key.trim().is_empty() {
                    self.form.start_check(&ctx);
                }
                ui.add_space(3.0);
                ui.label(egui::RichText::new(format!("Stays on this computer, in {}. Only sent to {}.", secrets::store_name(), info.name)).size(12.0).color(t.faint));
            }
            ui.add_space(10.0);
        }

        // Endpoint (local servers and custom).
        if info.local || info.id == "custom" {
            ui::label_caps(ui, "Address", &t);
            ui.add_space(4.0);
            ui::text_field(ui, &mut self.form.base_url, "http://localhost:8000/v1", false, "base-url", &t);
            ui.add_space(10.0);
        }

        // Check + model.
        let can_check = !matches!(self.form.status, Status::Checking) && (!info.keyed || self.form.has_key || !self.form.key.trim().is_empty());
        ui.horizontal(|ui| {
            let label = if self.form.connected() { "Check again" } else { "Connect" };
            let style = if self.form.connected() { Btn::Ghost } else { Btn::Teal };
            let resp = ui.add_enabled_ui(can_check, |ui| ui::button(ui, label, style, &t)).inner;
            if resp.clicked() {
                self.form.start_check(&ctx);
            }
            ui.add_space(10.0);
            match &self.form.status {
                Status::Idle => {}
                Status::Checking => {
                    let (r, _) = ui.allocate_exact_size(Vec2::new(30.0, 18.0), Sense::hover());
                    ui::busy_dots(ui, r.left_center(), t.teal_ink);
                    ui.label(egui::RichText::new(format!("Talking to {}…", info.name)).size(13.0).color(t.muted));
                }
                Status::Connected { models, at } => {
                    let k = motion::animate_from(&ctx, kid(("ok", self.form.provider.as_str())), 0.0, 1.0, Feel::BOUNCY);
                    let _ = at;
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
                    ui.painter().circle_filled(r.center(), 9.0 * k, t.teal_ink);
                    ui::glyph(ui.painter(), r.center() + Vec2::new(0.0, 0.5), icon::CHECK, 10.0 * k.clamp(0.0, 1.2), t.paper_on_ink);
                    let msg = if *models == 0 { "Connected".to_string() } else { format!("Connected · {models} models") };
                    ui.label(egui::RichText::new(msg).font(ui::semi(13.5)).color(t.teal_ink));
                }
                Status::Failed { msg, .. } => {
                    ui.label(egui::RichText::new(msg).size(13.0).color(t.red_ink));
                }
            }
        });
        if self.form.connected() {
            ui.add_space(12.0);
            if self.form.models.is_empty() && info.local {
                ui.label(egui::RichText::new(format!("{} has no models yet. Install one, then check again (for Ollama: ollama pull <model>).", info.name)).size(13.0).color(t.amber_ink));
            } else {
                let mut changed = false;
                ui.horizontal(|ui| {
                    ui::label_caps(ui, "Model", &t);
                    ui.add_space(12.0);
                    let cur = providers::pretty_model(&self.form.model);
                    egui::ComboBox::from_id_salt("model-pick").selected_text(if cur.is_empty() { "Pick a model".into() } else { cur }).width(280.0).show_ui(ui, |ui| {
                        for m in self.form.models.clone() {
                            changed |= ui.selectable_value(&mut self.form.model, m.clone(), providers::pretty_model(&m)).changed();
                        }
                    });
                    if info.id == "anthropic" && self.form.model.contains("haiku") {
                        ui.label(egui::RichText::new("fast and low cost: a good default").size(12.0).color(t.faint));
                    }
                });
                if changed {
                    let cfg = ProviderConfig { key: None, ..self.form.config() };
                    self.commit_provider(&cfg);
                    committed = true;
                }
            }
        }
        committed
    }

    /// Use this provider from now on.
    fn commit_provider(&mut self, cfg: &ProviderConfig) {
        let mut s = self.settings.clone();
        s.provider = cfg.provider.clone();
        s.model = cfg.model.clone();
        s.base_url = if providers::info(&cfg.provider).is_some_and(|i| i.local || i.id == "custom") { cfg.base_url.clone() } else { String::new() };
        self.apply(s);
    }

    /// Settings → AI provider.
    pub(crate) fn provider_settings(&mut self, ui: &mut egui::Ui) {
        let t = self.theme.clone();
        ui::label_caps(ui, "AI provider", &t);
        ui.add_space(6.0);
        ui::sheet(ui, &t, |ui| {
            let (dot, now) = match &self.planner {
                None => (t.faint, "connecting…".to_string()),
                Some(Ok(m)) => (t.teal_ink, format!("Using {}", pretty_planner(m))),
                Some(Err(e)) => (t.red_ink, format!("Off: {}", e.lines().next().unwrap_or(e))),
            };
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                ui.painter().circle_filled(r.center(), 4.0, dot);
                ui.label(egui::RichText::new(now).font(ui::semi(14.0)).color(t.ink));
            });
            ui.label(egui::RichText::new("Simple commands (open apps and sites, volume, media) never use the AI. Everything else is planned by the model you pick here.").size(12.5).color(t.muted));
            ui.add_space(12.0);
            self.provider_panel(ui, true);
            if !self.settings.provider.is_empty() {
                ui.add_space(8.0);
                if ui::link(ui, "Use the .env settings instead", &t).clicked() {
                    let mut s = self.settings.clone();
                    s.provider.clear();
                    s.model.clear();
                    s.base_url.clear();
                    self.apply(s);
                    self.form = ProviderForm::from_settings("", "", "");
                }
            }
            ui.add_space(4.0);
        });
        ui.add_space(20.0);
    }

    // ------------------------------------------------------------ onboarding

    pub(crate) fn onboarding(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let t = self.theme.clone();
        self.set_region(&ctx, None);
        let full = ui.max_rect();
        let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        let rect = full;
        ui.painter().rect_filled(rect, CornerRadius::ZERO, t.ground);
        let step = self.onboard_step;

        // How the character feels on each step.
        let mood = match step {
            1 => match &self.form.status {
                Status::Checking => Mood::Thinking,
                Status::Connected { at, .. } if at.elapsed() < Duration::from_millis(1600) => Mood::Done,
                Status::Failed { at, .. } if at.elapsed() < Duration::from_millis(900) => Mood::Failed,
                _ => Mood::Idle,
            },
            2 if self.meter.speech.load(Ordering::Relaxed) => Mood::Hearing,
            3 => Mood::Done,
            _ => Mood::Idle,
        };
        if matches!(mood, Mood::Done | Mood::Failed) {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        self.step_mascot(&ctx, mood);

        // The field: the whole window to say hello, then a band.
        let band = 236.0;
        let fh = motion::animate(&ctx, kid("ob-field"), if step == 0 { rect.height() } else { band }, Feel { stiffness: 210.0, damping: 24.0 });
        let k = ((fh - band) / (rect.height() - band)).clamp(0.0, 1.0);
        let field = Rect::from_min_size(rect.min, Vec2::new(rect.width(), fh));
        let fill = motion::color(&ctx, kid("ob-fill"), if mood == Mood::Failed { t.coral } else { t.teal }, Feel::SMOOTH);
        let ink = t.ink;
        let painter = ui.painter().clone();
        painter.rect_filled(field, CornerRadius::ZERO, fill);
        let fp = painter.with_clip_rect(field);

        // Drag strip, name, step dots.
        let strip = Rect::from_min_max(rect.min, Pos2::new(rect.right() - crate::CAPTION_W * 3.0, rect.top() + TOP_H));
        let sr = ui.interact(strip, kid("ob-strip"), Sense::click_and_drag());
        if sr.drag_started() {
            ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        let tile = Rect::from_min_size(Pos2::new(rect.left() + 26.0, rect.top() + 15.0), Vec2::splat(24.0));
        fp.rect_filled(tile, CornerRadius::same(7), ink);
        crate::mascot::Mascot::paint_still(&fp, tile.shrink(4.0), fill, 1.4);
        fp.text(Pos2::new(tile.right() + 10.0, tile.center().y), egui::Align2::LEFT_CENTER, "bungeejump", ui::semi(15.0), ink);
        ui::progress_dots(ui, Pos2::new(rect.center().x, tile.center().y), STEPS, step, ink);

        // The character: big when saying hello, then beside the title.
        let mw = (rect.width() * 0.34).clamp(220.0, 340.0);
        let big = Rect::from_center_size(Pos2::new(rect.right() - 70.0 - mw / 2.0, rect.center().y - 20.0), Vec2::new(mw, mw * 0.68));
        let small = Rect::from_center_size(Pos2::new(rect.right() - 120.0, TOP_H + (band - TOP_H) / 2.0 + rect.top()), Vec2::new(150.0, 102.0));
        let mrect = crate::lerp_rect(small, big, k);
        self.mascot_at = Some(mrect.center());
        self.mascot.paint(&fp, mrect, ink, 1.0 + 0.15 * (1.0 - k));
        if ui.interact(mrect, kid("ob-mascot"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            self.mascot.poke();
        }

        // Title: re-rises on each step.
        let (title, sub) = match step {
            0 => ("Hi, I’m bungeejump.", "Talk to your computer and I’ll do the clicking: open apps, write emails, find things, fill in forms."),
            1 => ("First, pick my brain.", "I use an AI model to plan the clicks. Simple commands work without one."),
            2 => ("Say something.", "Let’s check that I can hear you. Try “open Chrome”."),
            _ => ("You’re all set.", "I’ll wait in a small bar at the top of your screen. Just talk."),
        };
        let left = rect.left() + 40.0;
        let text_w = (mrect.left() - 40.0 - left).max(260.0);
        // Choreography: on the first hello the character lands first and the words follow its
        // catch; on later steps the title leads and the step's content follows a beat after.
        // The first hello is timed on the character's own clock (in step with its fall even if
        // the first frames stutter); later steps from when they appeared.
        let intro = step == 0 && !ctx.data(|d| d.get_temp::<bool>(kid("ob-went")).unwrap_or(false));
        let t0 = if intro { ctx.input(|i| i.time) - self.mascot.since_jump() as f64 } else { self.ob_t0(&ctx) };
        let first = crate::mascot::CATCH_AT - 0.12;
        let [d_title, d_sub, d_go, d_hint] = if intro { [first, first + 0.1, first + 0.26, first + 0.34] } else { [0.0, 0.05, 0.0, 0.0] };
        let k_title = motion::staged(&ctx, kid("ob-k-title"), t0, d_title, Feel::EMERGE);
        let k_sub = motion::staged(&ctx, kid("ob-k-sub"), t0, d_sub, Feel::EMERGE);
        // Opacity leads position: the words are readable before they stop moving.
        let (a, a_sub) = (motion::clamp01(k_title * 1.5), motion::clamp01(k_sub * 1.5));
        let title_font = ui::semi(if step == 0 { 50.0 } else { 38.0 });
        let tg = crate::layout_wrapped(&painter, title, &title_font, -title_font.size * 0.03, text_w, 2);
        let sg = painter.layout(sub.to_string(), ui::body(if step == 0 { 18.0 } else { 15.5 }), ink, text_w.min(560.0));
        let block_h = tg.size().y + 10.0 + sg.size().y + if step == 0 { 76.0 } else { 0.0 };
        let top = if step == 0 { field.center().y - block_h / 2.0 - 10.0 } else { field.top() + TOP_H + (band - TOP_H - block_h) / 2.0 };
        let rise = if step == 0 { 22.0 } else { 16.0 };
        let tsize = tg.size();
        fp.galley_with_override_text_color(Pos2::new(left, top + rise * (1.0 - k_title)), tg, ui::alpha(ink, a));
        fp.galley_with_override_text_color(Pos2::new(left, top + tsize.y + 10.0 + rise * (1.0 - k_sub)), sg.clone(), ui::alpha(ui::mix(ink, fill, 0.22), a_sub));
        if step == 0 {
            let r = Rect::from_min_size(Pos2::new(left, top + tsize.y + 10.0 + sg.size().y + 30.0), Vec2::new(150.0, 46.0));
            let appear = motion::staged(&ctx, kid("ob-go"), t0, d_go, Feel::BOUNCY);
            if appear > 0.01 && ui::button_at(ui, r, "Let’s go", Btn::OnField(ink), &t, "ob-go", appear).clicked() {
                self.onboard_go(&ctx, 1);
            }
            let hint = motion::clamp01(motion::staged(&ctx, kid("ob-hint"), t0, d_hint, Feel::EMERGE));
            fp.text(Pos2::new(r.right() + 18.0 - 8.0 * (1.0 - hint), r.center().y), egui::Align2::LEFT_CENTER, "about a minute", ui::body(13.5), ui::alpha(ink, 0.6 * hint));
        }

        // Paper: the step's content, sliding in from the side it came from.
        if step > 0 && rect.bottom() - field.bottom() > 60.0 {
            let foot_h = 64.0;
            let body = Rect::from_min_max(Pos2::new(rect.left() + 40.0, field.bottom() + 24.0), Pos2::new(rect.right() - 40.0, rect.bottom() - foot_h));
            let body = if body.width() > 860.0 { Rect::from_center_size(body.center(), Vec2::new(860.0, body.height())) } else { body };
            let kp = motion::staged(&ctx, kid("ob-k-paper"), t0, 0.08, Feel::EMERGE);
            let dir = ctx.data(|d| d.get_temp::<f32>(kid("ob-dir"))).unwrap_or(1.0);
            let px = 40.0 * dir * (1.0 - kp);
            let pa = motion::clamp01(kp * 1.4);
            ui.scope_builder(egui::UiBuilder::new().max_rect(body.translate(Vec2::new(px, 0.0))), |ui| {
                ui.set_clip_rect(Rect::from_min_max(Pos2::new(rect.left(), field.bottom()), Pos2::new(rect.right(), rect.bottom() - foot_h)));
                ui.multiply_opacity(pa);
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| match step {
                    1 => {
                        self.provider_panel(ui, false);
                    }
                    2 => self.ob_voice(ui),
                    _ => self.ob_ready(ui),
                });
            });

            // Footer: back, skip, continue.
            let foot = Rect::from_min_max(Pos2::new(body.left(), rect.bottom() - foot_h), Pos2::new(body.right(), rect.bottom() - 14.0));
            painter.hline(rect.x_range(), foot.top() - 1.0, Stroke::new(1.0, t.line));
            let cy = foot.center().y;
            let back = Rect::from_min_size(Pos2::new(foot.left(), cy - 18.0), Vec2::new(ui::button_w(ui, "Back"), 36.0));
            if ui::button_at(ui, back, "Back", Btn::Ghost, &t, "ob-back", 1.0).clicked() {
                self.onboard_go(&ctx, step - 1);
            }
            let (label, ready) = match step {
                1 => ("Continue", self.form.connected() || self.settings.provider.is_empty() && self.planner.as_ref().is_some_and(|p| p.is_ok())),
                3 => ("Start listening", true),
                _ => ("Continue", true),
            };
            let w = ui::button_w(ui, label) + 16.0;
            let next = Rect::from_min_size(Pos2::new(foot.right() - w, cy - 19.0), Vec2::new(w, 38.0));
            let appear = motion::animate(&ctx, kid("ob-next-ready"), if ready { 1.0 } else { 0.0 }, Feel::BOUNCY);
            if appear > 0.02 && ui::button_at(ui, next, label, Btn::Teal, &t, &format!("ob-next-{step}"), appear.max(0.0)).clicked() {
                if step == 3 {
                    self.finish_onboarding(&ctx);
                    return;
                }
                self.onboard_go(&ctx, step + 1);
            }
            if step == 1 && !ready {
                let g = painter.layout_no_wrap("Skip: simple commands still work".into(), ui::body(13.0), t.muted);
                let r = Rect::from_min_size(Pos2::new(foot.right() - g.size().x, cy - g.size().y / 2.0), g.size());
                let resp = ui.interact(r.expand(4.0), kid("ob-skip"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                let h = motion::animate(&ctx, kid("ob-skip-h"), if resp.hovered() { 1.0 } else { 0.0 }, Feel::SNAPPY);
                painter.galley_with_override_text_color(r.min, g, ui::mix(t.muted, t.ink, h));
                painter.hline(r.left()..=(r.left() + r.width() * h), r.bottom() + 1.0, Stroke::new(1.0, t.ink));
                if resp.clicked() {
                    self.onboard_go(&ctx, 2);
                }
            }
        }
        self.window_chrome(ui, rect, maximized, ink);
    }

    /// When the current onboarding step appeared (app time): its entrance is timed from here.
    fn ob_t0(&self, ctx: &egui::Context) -> f64 {
        let now = ctx.input(|i| i.time);
        ctx.data_mut(|d| *d.get_temp_mut_or_insert_with(kid("ob-t0"), || now))
    }

    pub(crate) fn onboard_go(&mut self, ctx: &egui::Context, step: usize) {
        let dir = if step > self.onboard_step { 1.0 } else { -1.0 };
        self.onboard_shown = Instant::now();
        self.onboard_step = step.min(STEPS - 1);
        // Replay the step's entrance (see the choreography in `onboarding`). Read the time first:
        // egui's context lock is not re-entrant, so `ctx.input` inside `data_mut` would hang.
        let now = ctx.input(|i| i.time);
        ctx.data_mut(|d| {
            d.insert_temp(kid("ob-t0"), now);
            d.insert_temp(kid("ob-dir"), dir);
            d.insert_temp(kid("ob-went"), true);
        });
        for id in ["ob-k-title", "ob-k-sub", "ob-k-paper"] {
            motion::set(ctx, kid(id), 0.0);
        }
        if step == 1 {
            // Already working from .env: show it as connected.
            if self.form.provider.is_empty() {
                self.form = ProviderForm::from_settings(&self.settings.provider, &self.settings.model, &self.settings.base_url);
            }
            if !self.form.connected() && self.form.has_key {
                self.form.start_check(ctx);
            }
        }
    }

    fn finish_onboarding(&mut self, ctx: &egui::Context) {
        let mut s = self.settings.clone();
        s.onboarded = true;
        self.apply(s);
        self.page = Page::Now;
        self.toast("Listening. Just say what you need.");
        self.set_compact(ctx, true);
    }

    /// Step 2: a live voice check.
    fn ob_voice(&mut self, ui: &mut egui::Ui) {
        let t = self.theme.clone();
        let ctx = ui.ctx().clone();
        let mut s = self.settings.clone();
        // Level meter: the bar follows your voice, the dots under it mark what it heard.
        let lvl = self.levels.back().copied().unwrap_or(0.0);
        let speaking = self.meter.speech.load(Ordering::Relaxed);
        let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 64.0), Sense::hover());
        let p = ui.painter();
        p.rect_filled(r, CornerRadius::same(16), t.sheet);
        p.rect_stroke(r, CornerRadius::same(16), Stroke::new(1.0, t.line), egui::StrokeKind::Inside);
        let n = self.levels.len().max(1);
        let bw = (r.width() - 40.0) / n as f32;
        let live = self.voice.is_some() && self.voice_error.is_none();
        for (i, v) in self.levels.iter().enumerate() {
            let v = if live { *v } else { 0.0 };
            let h = 4.0 + (r.height() - 22.0) * v.clamp(0.0, 1.0);
            let x = r.left() + 20.0 + i as f32 * bw + bw / 2.0;
            let c = if speaking { ui::mix(t.teal, t.teal_ink, v) } else { ui::mix(t.line2, t.teal, v) };
            p.line_segment([Pos2::new(x, r.center().y - h / 2.0), Pos2::new(x, r.center().y + h / 2.0)], Stroke::new((bw - 3.0).clamp(2.0, 6.0), c));
        }
        let _ = lvl;
        ui.add_space(10.0);
        let partial = self.meter.partial.lock().unwrap().clone();
        let heard = self.heard.as_ref().filter(|h| h.2.elapsed() < Duration::from_secs(8)).map(|h| h.0.clone());
        let (msg, col) = if let Some(e) = &self.voice_error {
            (format!("Voice is off ({}). You can still type commands.", e.lines().next().unwrap_or(e).trim_end_matches('.')), t.amber_ink)
        } else if self.voice.is_none() {
            ("Starting the microphone…".to_string(), t.muted)
        } else if speaking && !partial.is_empty() {
            (format!("“{partial}”"), t.ink)
        } else if let Some(h) = heard {
            (format!("I heard “{h}”. Sounds good."), t.teal_ink)
        } else if speaking {
            ("I can hear you…".to_string(), t.teal_ink)
        } else {
            ("Waiting for your voice.".to_string(), t.muted)
        };
        ui.label(egui::RichText::new(msg).font(ui::semi(16.0)).color(col));
        ctx.request_repaint_after(Duration::from_millis(120));
        ui.add_space(16.0);
        ui::sheet(ui, &t, |ui| {
            let mic_now = self.voice.as_ref().map(|v| v.mic.clone()).unwrap_or_default();
            ui::row(ui, "Microphone", &mic_now, &t, |ui| {
                let cur = s.mic.clone().unwrap_or_else(|| "System default".into());
                egui::ComboBox::from_id_salt("ob-mic").selected_text(crate::short(&cur, 30)).width(240.0).show_ui(ui, |ui| {
                    ui.selectable_value(&mut s.mic, None, "System default");
                    for m in &self.mics {
                        ui.selectable_value(&mut s.mic, Some(m.clone()), m.as_str());
                    }
                });
            });
            if bj_platform::talk::supported() {
                ui::divider(ui, &t);
                crate::talk_key_row(ui, &t, &self.shared, &mut self.capturing, &mut s);
            }
            ui::divider(ui, &t);
            let mut mode: u8 = if s.key_only && s.talk_key != 0 { 2 } else if s.wake { 1 } else { 0 };
            let opts: &[&str] = if s.talk_key != 0 { &["Always", "After “Bungee”", "Only with the key"] } else { &["Always", "After “Bungee”"] };
            let sub = match mode {
                2 => "I only listen while you hold the talk key (or after a double-press)",
                1 => "With “Bungee” first, I ignore everything else you say",
                _ => "I act on anything that sounds like a command",
            };
            ui::row(ui, "When should I listen?", sub, &t, |ui| {
                ui::segmented(ui, &mut mode, opts, &t);
            });
            s.wake = mode == 1;
            s.key_only = mode == 2;
        });
        self.apply(s);
    }

    /// Step 3: things to say, and the hotkey.
    fn ob_ready(&mut self, ui: &mut egui::Ui) {
        let t = self.theme.clone();
        let ctx = ui.ctx().clone();
        let examples = [
            ("Open Gmail and write to Ravi about Friday", "drafts it, you check and send"),
            ("Turn the volume down to 20", "instant, no AI needed"),
            ("Find the invoice PDF in Downloads", "opens the folder and selects it"),
        ];
        #[cfg(target_os = "macos")]
        {
            mac_permissions(ui, &t);
            ui.add_space(14.0);
        }
        let w = ui.available_width();
        for (i, (say, what)) in examples.iter().enumerate() {
            let appear = motion::animate_from(&ctx, kid(("ob-ex", i)), 0.0, if self.onboard_shown.elapsed() > Duration::from_millis(120 + 90 * i as u64) { 1.0 } else { 0.0 }, Feel::BOUNCY);
            if appear < 1.0 {
                ctx.request_repaint();
            }
            let (r, _) = ui.allocate_exact_size(Vec2::new(w, 58.0), Sense::hover());
            let r = r.translate(Vec2::new(0.0, 14.0 * (1.0 - appear)));
            let a = motion::clamp01(appear);
            let p = ui.painter();
            p.rect(r.shrink2(Vec2::new(0.0, 4.0)), CornerRadius::same(14), ui::alpha(t.sheet, a), Stroke::new(1.0, ui::alpha(t.line, a)), egui::StrokeKind::Inside);
            p.text(Pos2::new(r.left() + 18.0, r.center().y - 8.0), egui::Align2::LEFT_CENTER, format!("“{say}”"), ui::semi(15.0), ui::alpha(t.ink, a));
            p.text(Pos2::new(r.left() + 18.0, r.center().y + 11.0), egui::Align2::LEFT_CENTER, *what, ui::body(12.5), ui::alpha(t.muted, a));
        }
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            for key in hotkey_keys() {
                let g = ui.painter().layout_no_wrap(key.to_string(), ui::mono_font(12.5), t.ink);
                let (r, _) = ui.allocate_exact_size(g.size() + Vec2::new(16.0, 10.0), Sense::hover());
                ui.painter().rect(r, CornerRadius::same(6), t.sheet, Stroke::new(1.0, t.line2), egui::StrokeKind::Inside);
                ui.painter().galley(r.center() - g.size() / 2.0, g, t.ink);
            }
            ui.label(egui::RichText::new("listen now · press twice to pause").size(13.0).color(t.muted));
        });
    }
}

/// macOS: the permissions bungeejump needs, with their live state and a shortcut to each pane of
/// System Settings. Accessibility is required; Screen Recording only for the screenshot fallback.
#[cfg(target_os = "macos")]
pub(crate) fn mac_permissions(ui: &mut egui::Ui, t: &ui::Theme) {
    let ax = bj_platform::mac::trusted(false);
    let sc = bj_platform::mac::screen_capture_allowed();
    let on = |ui: &mut egui::Ui| {
        ui.label(egui::RichText::new("Allowed").font(ui::semi(13.5)).color(t.teal_ink));
    };
    ui::sheet(ui, t, |ui| {
        let sub = if ax { "I can see and press things in your apps" } else { "Required: turn bungeejump on in the list, then come back" };
        ui::row(ui, "Accessibility", sub, t, |ui| {
            if ax {
                on(ui);
            } else if ui::button(ui, "Open settings", Btn::Teal, t).clicked() {
                bj_platform::mac::trusted(true);
                open_url("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility");
            }
        });
        ui::divider(ui, t);
        let sub = if sc { "I can look at apps that don't describe themselves" } else { "Optional: for apps I can't read (canvases, games)" };
        ui::row(ui, "Screen Recording", sub, t, |ui| {
            if sc {
                on(ui);
            } else if ui::button(ui, "Open settings", Btn::Ghost, t).clicked() {
                bj_platform::mac::request_screen_capture();
                open_url("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture");
            }
        });
    });
    // The state changes in System Settings: look again every second.
    ui.ctx().request_repaint_after(Duration::from_secs(1));
}

/// The listen-now hotkey, as text ("Ctrl+Alt+Space" or "⌃⌥Space").
pub fn hotkey_label() -> &'static str {
    if cfg!(target_os = "macos") {
        "⌃⌥Space"
    } else {
        "Ctrl+Alt+Space"
    }
}

/// The listen-now hotkey, as keycaps.
fn hotkey_keys() -> [&'static str; 3] {
    if cfg!(target_os = "macos") {
        ["⌃", "⌥", "Space"]
    } else {
        ["Ctrl", "Alt", "Space"]
    }
}

/// "anthropic:claude-haiku-5-5" → "Claude Haiku 5.5 (Claude)".
fn pretty_planner(name: &str) -> String {
    let (p, m) = name.split_once(':').unwrap_or(("", name));
    let pname = providers::info(p).map(|i| i.name).unwrap_or(p);
    let model = providers::pretty_model(m);
    if model.starts_with(pname) || pname.is_empty() {
        model
    } else {
        format!("{model} on {pname}")
    }
}

/// Open a web page in the default browser.
pub fn open_url(url: &str) {
    #[cfg(windows)]
    let _ = std::process::Command::new("explorer.exe").arg(url).spawn();
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("/usr/bin/open").arg(url).spawn();
}

/// Events the onboarding cares about (kept here so main.rs only forwards them).
pub fn note_event(app: &mut App, e: &Event) {
    if let Event::AgentReady { planner: Some(_), .. } = e {
        // A provider set in .env counts as connected on the provider step.
        if app.settings.provider.is_empty() && app.form.has_key && !app.form.connected() && app.form.rx.is_none() {
            app.form.status = Status::Connected { models: 0, at: Instant::now() - Duration::from_secs(5) };
        }
    }
}

