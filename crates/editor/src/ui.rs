//! The editor's widgets and behaviour, independent of any window system.
//!
//! [`EditorUi::draw`] is a plain egui function: the embedded window calls it
//! every frame, and the tests drive the very same function with real pointer
//! and keyboard input.
//!
//! The editor keeps no copy of the patch. Every frame it reads the values
//! from the [`HostPort`], so host automation and state restores show up by
//! themselves and nothing can be echoed back.

use crate::library::{self, LibraryError};
use crate::port::HostPort;
use crate::{theme, views};
use egui::{Rect, Sense, Vec2};
use mb_core::engine::{Meter, CEILING_KNEE};
use mb_core::params::{Group, ParamId, ParamValues, DESCRIPTORS};
use mb_core::presets::{self, FACTORY, PHI};
use mb_core::spectrum::{note_hz, Snapshot, TreeParams, Voicing};
use mb_core::state::{Preset, MAX_NAME_BYTES};
use std::path::PathBuf;

/// Frames without a new meter publish after which telemetry is shown as
/// "audio not running" instead of a stale value.
const STALE_FRAMES: u32 = 45;

/// Status text when the plugin refuses an edit.
const QUEUE_FULL: &str = "The plugin is not taking edits right now (its edit queue is full)";
/// Sample rate assumed for the preview while no audio telemetry exists.
pub const PREVIEW_SAMPLE_RATE: f64 = 48_000.0;
/// Fundamental of the preview while nothing plays: A4.
pub const PREVIEW_HZ: f64 = 440.0;

/// The tree controls, always visible, in display order.
pub const PRIMARY: [ParamId; 7] =
    [ParamId::Depth, ParamId::Ratio, ParamId::Offset, ParamId::BranchMix, ParamId::Decay, ParamId::Dispersion, ParamId::Spread];
/// The compact envelope.
pub const ENVELOPE: [ParamId; 4] = [ParamId::Attack, ParamId::DecayTime, ParamId::Sustain, ParamId::Release];
/// Behind the "Advanced" disclosure.
pub const ADVANCED: [ParamId; 6] = [
    ParamId::VelocityAmp,
    ParamId::VelocityDepth,
    ParamId::RatioLfoRate,
    ParamId::RatioLfoAmount,
    ParamId::DepthLfoRate,
    ParamId::DepthLfoAmount,
];
/// Ratio quick picks.
pub const RATIO_PICKS: [(&str, f64); 4] = [("1.5", 1.5), ("φ", PHI), ("2", 2.0), ("3", 3.0)];

/// What the pictures on screen were computed from, for the last frame.
#[derive(Clone, Debug)]
pub struct ViewModel {
    pub snapshot: Snapshot,
    /// `true` when fundamental, depth and ratio come from live telemetry of
    /// a sounding note; `false` for the A4 preview of the patch.
    pub live: bool,
    pub audible: usize,
    pub masked: usize,
    pub wave: Vec<f32>,
}

/// Editor view state. Holds nothing the plugin needs to persist.
#[derive(Debug)]
pub struct EditorUi {
    /// Parameter whose slider is being dragged inside a begun gesture.
    dragging: Option<ParamId>,
    /// A drag that a state restore interrupted: ignored until it ends.
    suppressed: Option<ParamId>,
    seen_restores: Option<u32>,
    /// Last user-visible message.
    pub status: String,
    /// Factory preset shown when the patch matches none exactly.
    last_factory: usize,
    advanced_open: bool,
    log_spectrum: bool,
    library_open: bool,
    save_name: String,
    import_path: String,
    confirm_overwrite: bool,
    /// Folder for user presets (`None`: unavailable).
    pub preset_dir: Option<PathBuf>,
    listing: Vec<(String, PathBuf)>,
    meter: Meter,
    meter_seq: u32,
    meter_stale: u32,
    meter_seen: bool,
    hold_l: f32,
    hold_r: f32,
    hold_pre: f32,
    view: Option<ViewModel>,
    view_key: Option<(Voicing, f64, f64)>,
}

impl Default for EditorUi {
    fn default() -> Self {
        Self::new()
    }
}

/// Decibels for a linear level, floored at -90.
fn db(x: f32) -> f32 {
    (20.0 * x.max(1.0e-9).log10()).max(-90.0)
}

/// Name of the note nearest to `hz`, with its octave (A4 = 440 Hz).
pub fn note_name(hz: f64) -> String {
    const NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
    let key = (69.0 + 12.0 * (hz.max(1.0) / 440.0).log2()).round() as i32;
    format!("{}{}", NAMES[key.rem_euclid(12) as usize], key.div_euclid(12) - 1)
}

fn snapshot_values(port: &dyn HostPort) -> ParamValues {
    ParamValues(std::array::from_fn(|i| port.param(DESCRIPTORS[i].id)))
}

impl EditorUi {
    pub fn new() -> Self {
        EditorUi {
            dragging: None,
            suppressed: None,
            seen_restores: None,
            status: String::new(),
            last_factory: 0,
            advanced_open: false,
            log_spectrum: true,
            library_open: false,
            save_name: String::new(),
            import_path: String::new(),
            confirm_overwrite: false,
            preset_dir: library::user_preset_dir(),
            listing: Vec::new(),
            meter: Meter::default(),
            meter_seq: 0,
            meter_stale: 0,
            meter_seen: false,
            hold_l: 0.0,
            hold_r: 0.0,
            hold_pre: 0.0,
            view: None,
            view_key: None,
        }
    }

    /// What the pictures of the last frame were computed from.
    pub fn view(&self) -> Option<&ViewModel> {
        self.view.as_ref()
    }

    /// The parameter currently being dragged, if any.
    pub fn dragging(&self) -> Option<ParamId> {
        self.dragging
    }

    /// The editor is going away, possibly in the middle of a drag: ends the
    /// open gesture so the host is not left waiting for it.
    pub fn closing(&mut self, port: &dyn HostPort) {
        if let Some(id) = self.dragging.take() {
            port.end(id);
        }
    }

    fn poll_meter(&mut self, port: &dyn HostPort) -> bool {
        let Some(reading) = port.meter() else { return false };
        // The counter only moves when the audio thread publishes, so "live"
        // means a publish happened since the last frame that saw one.
        // Visual ballistics only: a held value falls, and is never below
        // the newest real measurement. (Falling first matters: a steady
        // level is then shown as itself, not 7 % low, and a level just
        // above the ceiling's knee still reads as "active".)
        self.hold_l *= 0.93;
        self.hold_r *= 0.93;
        self.hold_pre *= 0.93;
        // No complete reading this time counts as nothing new.
        if let Some((m, seq)) = reading.filter(|(_, seq)| *seq != self.meter_seq) {
            self.meter_seen = true;
            self.meter_seq = seq;
            self.meter_stale = 0;
            self.meter = m;
            self.hold_l = self.hold_l.max(m.peak_l);
            self.hold_r = self.hold_r.max(m.peak_r);
            self.hold_pre = self.hold_pre.max(m.pre_peak);
        } else {
            self.meter_stale = self.meter_stale.saturating_add(1);
        }
        true
    }

    /// Whether real, current audio telemetry is available.
    pub fn meter_live(&self) -> bool {
        self.meter_seen && self.meter_stale < STALE_FRAMES
    }

    /// A state restore replaced the patch: an open drag is over (the host
    /// gets its end), and the rest of that drag is ignored.
    fn follow_restores(&mut self, port: &dyn HostPort) {
        let now = port.restore_generation();
        if self.seen_restores.is_some_and(|seen| seen != now) {
            if let Some(id) = self.dragging.take() {
                port.end(id);
                self.suppressed = Some(id);
            }
            self.status = "The host restored a state".into();
        }
        self.seen_restores = Some(now);
    }

    /// One complete gesture: begin, value, end. `false` (and a status
    /// line) if the plugin refused it.
    fn set_once(&mut self, port: &dyn HostPort, id: ParamId, plain: f64) -> bool {
        // The queue can have room for a gesture's begin and end but not for
        // its value: that counts as refused too.
        let rejected = port.rejected_edits();
        let taken = port.begin(id) && {
            port.set(id, plain);
            port.end(id);
            port.rejected_edits() == rejected
        };
        if !taken {
            self.status = QUEUE_FULL.into();
        }
        taken
    }

    /// Applies a whole patch from the editor: one gesture per parameter
    /// that actually changes. Says what happened in the status line:
    /// `loaded` if every change was taken, otherwise that the patch was
    /// not (or only partly) applied.
    fn apply_patch(&mut self, port: &dyn HostPort, values: &ParamValues, loaded: String) {
        let mut refused = 0;
        for d in DESCRIPTORS.iter() {
            if port.param(d.id) != values.get(d.id) && !self.set_once(port, d.id, values.get(d.id)) {
                refused += 1;
            }
        }
        self.status = if refused == 0 { loaded } else { format!("Not loaded completely: {refused} control(s) were refused. {QUEUE_FULL}") };
    }

    fn rebuild_view(&mut self, port: &dyn HostPort) {
        let v = snapshot_values(port);
        let playing = self.meter_live() && self.meter.voices > 0 && self.meter.fundamental > 0.0;
        let live = self.meter_live();
        let (f0, depth, ratio) = if playing {
            (self.meter.fundamental as f64, self.meter.depth as f64, self.meter.ratio as f64)
        } else {
            (PREVIEW_HZ, v.get(ParamId::Depth), v.get(ParamId::Ratio))
        };
        let fs = if live && self.meter.sample_rate > 0.0 { self.meter.sample_rate as f64 } else { PREVIEW_SAMPLE_RATE };
        let voicing = Voicing {
            tree: TreeParams { ratio, offset: v.get(ParamId::Offset), branch: v.get(ParamId::BranchMix), decay: v.get(ParamId::Decay) },
            depth,
            dispersion: v.get(ParamId::Dispersion),
            spread: v.get(ParamId::Spread),
        };
        let key = (voicing, f0, fs);
        if self.view_key != Some(key) || self.view.as_ref().is_none_or(|w| w.live != playing) {
            let snapshot = Snapshot::new(&voicing, f0, fs);
            let wave = views::wave_samples(&snapshot);
            self.view =
                Some(ViewModel { audible: snapshot.audible_count(), masked: snapshot.masked_count(), snapshot, live: playing, wave });
            self.view_key = Some(key);
        }
    }

    /// Draws the whole editor.
    pub fn draw(&mut self, ui: &mut egui::Ui, port: &dyn HostPort) {
        theme::apply(ui.ctx());
        self.follow_restores(port);
        let telemetry = self.poll_meter(port);
        self.rebuild_view(port);
        egui::Frame::new().fill(theme::BG).inner_margin(8.0).show(ui, |ui| {
            egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
                self.header(ui, port, telemetry);
                ui.separator();
                self.pictures(ui);
                ui.separator();
                self.controls(ui, port);
                if self.library_open {
                    ui.separator();
                    self.library(ui, port);
                }
                self.status_line(ui, port, telemetry);
                // Keeps the last row clear of the scroll bar that floats over the bottom edge.
                ui.add_space(16.0);
            });
        });
    }

    fn header(&mut self, ui: &mut egui::Ui, port: &dyn HostPort, telemetry: bool) {
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new("MANDELBROT").strong().color(theme::ACCENT));

            // Preset selector: previous, chooser, next.
            let current = presets::matching(&snapshot_values(port));
            if let Some(p) = current {
                self.last_factory = FACTORY.iter().position(|f| f.name == p.name).unwrap_or(0);
            }
            let mut pick: Option<usize> = None;
            if ui.button("<").on_hover_text("Previous factory preset").clicked() {
                pick = Some((self.last_factory + FACTORY.len() - 1) % FACTORY.len());
            }
            let shown = match current {
                Some(p) => p.name.to_owned(),
                None => "Custom patch".to_owned(),
            };
            ui.label("Preset");
            let combo = egui::ComboBox::from_id_salt("preset").selected_text(shown.clone()).width(170.0).height(420.0).show_ui(ui, |ui| {
                for (i, p) in FACTORY.iter().enumerate() {
                    if ui.selectable_label(current.is_some_and(|c| c.name == p.name), p.name).on_hover_text(p.description).clicked() {
                        pick = Some(i);
                    }
                }
            });
            // The accessible name carries what is selected, so assistive tools (and tests) read it.
            combo.response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, format!("Preset: {shown}")));
            if ui.button(">").on_hover_text("Next factory preset").clicked() {
                pick = Some(if current.is_some() { (self.last_factory + 1) % FACTORY.len() } else { self.last_factory });
            }
            if let Some(i) = pick {
                self.apply_patch(port, &FACTORY[i].values(), format!("Loaded {}", FACTORY[i].name));
                self.last_factory = i;
            }
            if ui.selectable_label(self.library_open, "Save / Load").on_hover_text("Your own preset files").clicked() {
                self.library_open = !self.library_open;
                if self.library_open {
                    self.refresh_listing();
                }
            }

            // Master gain.
            self.param_slider(ui, port, ParamId::GainDb, 90.0);
        });

        // Real output meters, on a row of their own so that the two channels stay side by side.
        ui.horizontal_wrapped(|ui| {
            if !telemetry {
                ui.label(egui::RichText::new("Meters unavailable in this host").color(theme::DIM));
            } else if !self.meter_live() {
                ui.label(egui::RichText::new("Meters: audio not running").color(theme::DIM));
            } else {
                for (name, value) in [("L", self.hold_l), ("R", self.hold_r)] {
                    let (rect, _) = ui.allocate_exact_size(Vec2::new(64.0, 10.0), Sense::hover());
                    let frac = ((db(value) + 60.0) / 60.0).clamp(0.0, 1.0);
                    ui.painter().rect_filled(rect, 2.0, theme::RAISED);
                    let mut fill = rect;
                    fill.set_width(rect.width() * frac);
                    ui.painter().rect_filled(fill, 2.0, if value >= CEILING_KNEE { theme::HOT } else { theme::COLD });
                    ui.label(egui::RichText::new(format!("{name} {:5.1} dB", db(value))).monospace().small());
                }
                let shaping = self.hold_pre > CEILING_KNEE;
                let text = if shaping { format!("Ceiling active ({:+.1} dB in)", db(self.hold_pre)) } else { "Ceiling idle".to_owned() };
                ui.label(egui::RichText::new(text).color(if shaping { theme::WARN } else { theme::DIM }).small()).on_hover_text(
                    "Output above 0.85 of full scale is rounded off so it never passes 0.99. Lower Gain if this is active most of the time.",
                );
                ui.label(egui::RichText::new(format!("Voices {}/16", self.meter.voices)).color(theme::DIM).small());
            }
        });
    }

    fn pictures(&mut self, ui: &mut egui::Ui) {
        let Some(view) = self.view.clone() else { return };
        let s = &view.snapshot;
        let source = if view.live { "playing" } else { "preview at A4" };
        ui.label(
            egui::RichText::new(format!(
                "Depth {:.2}   Ratio {:.3}   Fundamental {:.1} Hz ({}, {source})   {} partials audible, {} masked above {:.0} Hz",
                s.voicing.depth,
                s.voicing.tree.ratio,
                s.fundamental,
                note_name(s.fundamental),
                view.audible,
                view.masked,
                0.40 * s.sample_rate,
            ))
            .color(theme::COLD)
            .small(),
        );
        let width = ui.available_width().max(400.0);
        let height = (ui.available_height() - 250.0).clamp(150.0, 420.0);
        ui.horizontal_top(|ui| {
            let tree_width = (width * 0.48).floor();
            ui.vertical(|ui| {
                ui.label(egui::RichText::new("Spectral tree: levels 0 to 5, branch width = weight").color(theme::DIM).small());
                let (resp, painter) = ui.allocate_painter(Vec2::new(tree_width, height), Sense::hover());
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, "Spectral tree"));
                views::paint_tree(&painter, resp.rect, s);
            });
            ui.vertical(|ui| {
                let right = (width - tree_width - 16.0).max(180.0);
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Spectrum (model), 0 to -72 dB").color(theme::DIM).small());
                    if ui.selectable_label(self.log_spectrum, "Log").on_hover_text("Logarithmic frequency axis from 20 Hz").clicked() {
                        self.log_spectrum = true;
                    }
                    if ui
                        .selectable_label(!self.log_spectrum, "Linear")
                        .on_hover_text("Linear frequency axis to half the sample rate")
                        .clicked()
                    {
                        self.log_spectrum = false;
                    }
                });
                let spec_height = (height * 0.55).floor();
                let (resp, painter) = ui.allocate_painter(Vec2::new(right, spec_height), Sense::hover());
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, "Spectrum"));
                views::paint_spectrum(&painter, resp.rect, s, self.log_spectrum);
                let integer = s.voicing.tree.ratio.fract() == 0.0 && s.voicing.tree.offset.fract() == 0.0;
                let period = if integer { "one fundamental period repeats" } else { "not periodic: a window of the model, not a cycle" };
                ui.label(
                    egui::RichText::new(format!(
                        "Model waveform, steady state, {} ({period}). Not the live output.",
                        note_name(s.fundamental)
                    ))
                    .color(theme::DIM)
                    .small(),
                );
                let (resp, painter) = ui.allocate_painter(Vec2::new(right, (height - spec_height - 22.0).max(40.0)), Sense::hover());
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, "Model waveform"));
                views::paint_wave(&painter, resp.rect, &view.wave);
            });
        });
    }

    /// One slider with its gesture handling. `width` is the track width.
    fn param_slider(&mut self, ui: &mut egui::Ui, port: &dyn HostPort, id: ParamId, width: f32) {
        let d = id.desc();
        let plain = port.param(id);
        let tip = format!(
            "{} ({} to {}; double-click the name for the default, {})",
            d.tooltip,
            d.format_plain(d.min),
            d.format_plain(d.max),
            d.format_plain(d.default)
        );
        // The name doubles as the reset control (the slider itself only senses drags).
        let name = ui.add_sized([104.0, 16.0], egui::Label::new(d.label).truncate().sense(Sense::click())).on_hover_text(&tip);
        if name.double_clicked() {
            let _ = self.set_once(port, id, d.default);
        }
        let mut n = d.to_normalized(plain);
        ui.spacing_mut().slider_width = width;
        let resp = ui.add(egui::Slider::new(&mut n, 0.0..=1.0).show_value(false)).on_hover_text(&tip);
        resp.widget_info(|| egui::WidgetInfo::slider(true, n, d.label));

        if resp.drag_started() && self.suppressed != Some(id) {
            if port.begin(id) {
                self.dragging = Some(id);
            } else {
                self.suppressed = Some(id);
                self.status = QUEUE_FULL.into();
            }
        }
        if resp.changed() && self.suppressed != Some(id) {
            let value = d.to_plain(n);
            if self.dragging == Some(id) {
                port.set(id, value);
            } else {
                // A click on the track or a keyboard step: a complete edit.
                let _ = self.set_once(port, id, value);
            }
        }
        if resp.drag_stopped() {
            if self.dragging == Some(id) {
                port.end(id);
                self.dragging = None;
            }
            if self.suppressed == Some(id) {
                self.suppressed = None;
            }
        }
        ui.label(egui::RichText::new(d.format_plain(port.param(id))).color(theme::COLD).monospace());
    }

    fn param_row(&mut self, ui: &mut egui::Ui, port: &dyn HostPort, id: ParamId) {
        ui.horizontal(|ui| self.param_slider(ui, port, id, 120.0));
    }

    fn controls(&mut self, ui: &mut egui::Ui, port: &dyn HostPort) {
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.label(egui::RichText::new("Tree").color(theme::ACCENT).strong());
                for id in PRIMARY {
                    self.param_row(ui, port, id);
                    if id == ParamId::Ratio {
                        ui.horizontal(|ui| {
                            ui.add_space(110.0);
                            for (name, value) in RATIO_PICKS {
                                let on = port.param(ParamId::Ratio) == value;
                                let resp = ui.selectable_label(on, name).on_hover_text(format!("Ratio {value:.3}"));
                                resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, format!("Ratio {name}")));
                                if resp.clicked() {
                                    let _ = self.set_once(port, ParamId::Ratio, value);
                                }
                            }
                        });
                    }
                }
            });
            ui.add_space(12.0);
            ui.vertical(|ui| {
                ui.label(egui::RichText::new("Envelope").color(theme::ACCENT).strong());
                for id in ENVELOPE {
                    self.param_row(ui, port, id);
                }
                ui.add_space(4.0);
                let header = egui::CollapsingHeader::new("Advanced").open(Some(self.advanced_open)).show(ui, |ui| {
                    for (group, title) in [(Group::Velocity, "Velocity"), (Group::Motion, "Motion")] {
                        ui.label(egui::RichText::new(title).color(theme::ACCENT));
                        for id in ADVANCED.iter().filter(|id| id.desc().group == group) {
                            self.param_row(ui, port, *id);
                        }
                    }
                });
                if header.header_response.clicked() {
                    self.advanced_open = !self.advanced_open;
                }
            });
        });
    }

    fn status_line(&mut self, ui: &mut egui::Ui, port: &dyn HostPort, telemetry: bool) {
        let mut notes: Vec<String> = Vec::new();
        if telemetry && self.meter_seen {
            let m = &self.meter;
            if m.faults > 0 {
                notes.push(format!("{} internal fault(s): please report this", m.faults));
            }
            if m.event_overflows > 0 {
                notes.push(format!("{} block(s) carried too many events and were silenced", m.event_overflows));
            }
            if m.ledger_overflows > 0 {
                notes.push(format!("{} note overflow(s): more than 128 keys were held", m.ledger_overflows));
            }
            if m.malformed_events > 0 {
                notes.push(format!("{} malformed event(s) ignored", m.malformed_events));
            }
            if m.note_ends_dropped > 0 {
                notes.push(format!("{} note end(s) were not collected by the host and were dropped", m.note_ends_dropped));
            }
            if m.steals > 0 {
                notes.push(format!("{} voice(s) stolen (16 voices)", m.steals));
            }
        }
        let rejected = port.rejected_edits();
        if rejected > 0 {
            notes.push(format!("{rejected} edit(s) rejected: the edit queue was full"));
        }
        let refused = port.refused_reports();
        if refused > 0 {
            notes.push(format!("{refused} gesture report(s) dropped: the host kept refusing them (the edits were applied)"));
        }
        if !self.status.is_empty() || !notes.is_empty() {
            ui.separator();
        }
        if !self.status.is_empty() {
            ui.colored_label(theme::WARN, &self.status);
        }
        if !notes.is_empty() {
            ui.label(egui::RichText::new(notes.join("   ·   ")).color(theme::DIM).small());
        }
    }

    fn refresh_listing(&mut self) {
        self.listing = self.preset_dir.as_deref().map(library::list).unwrap_or_default();
    }

    fn library(&mut self, ui: &mut egui::Ui, port: &dyn HostPort) {
        ui.label(egui::RichText::new("Preset files").color(theme::ACCENT).strong());
        match &self.preset_dir {
            Some(d) => ui.label(egui::RichText::new(format!("Folder: {}", d.display())).color(theme::DIM).small()),
            None => ui.label(egui::RichText::new("No preset folder is available on this system").color(theme::WARN)),
        };
        ui.horizontal(|ui| {
            let label = ui.label("Save as");
            let edit = ui
                .add(
                    egui::TextEdit::singleline(&mut self.save_name)
                        .char_limit(MAX_NAME_BYTES / 4)
                        .desired_width(160.0)
                        .hint_text("preset name"),
                )
                .labelled_by(label.id);
            if edit.changed() {
                self.confirm_overwrite = false;
            }
            let label = if self.confirm_overwrite { "Overwrite" } else { "Save" };
            if ui.button(label).clicked() {
                self.save(port);
            }
        });
        ui.horizontal(|ui| {
            let label = ui.label("Load file");
            ui.add(egui::TextEdit::singleline(&mut self.import_path).desired_width(300.0).hint_text("path to a .mandelbrotpreset file"))
                .labelled_by(label.id);
            if ui.button("Load").clicked() {
                let path = PathBuf::from(self.import_path.trim());
                self.import(&path, port);
            }
        });
        let listing = self.listing.clone();
        if listing.is_empty() {
            ui.label(egui::RichText::new("No saved presets yet").color(theme::DIM));
        }
        ui.horizontal_wrapped(|ui| {
            for (name, path) in listing {
                if ui.button(format!("Load {name}")).clicked() {
                    self.import(&path, port);
                }
            }
        });
    }

    fn save(&mut self, port: &dyn HostPort) {
        let Some(dir) = self.preset_dir.clone() else {
            self.status = LibraryError::NoDirectory.to_string();
            return;
        };
        let preset = Preset { name: self.save_name.trim().to_owned(), params: snapshot_values(port) };
        if mb_core::state::validate_name(&preset.name).is_err() {
            self.status = LibraryError::BadName.to_string();
            return;
        }
        match library::save(&dir, &preset, self.confirm_overwrite) {
            Ok(path) => {
                self.status = format!("Saved {}", path.display());
                self.confirm_overwrite = false;
                self.refresh_listing();
            }
            Err(LibraryError::Exists(path)) => {
                self.status = format!("{} already exists. Press Overwrite to replace it.", path.display());
                self.confirm_overwrite = true;
            }
            Err(e) => self.status = e.to_string(),
        }
    }

    /// Loads a preset file. On any error the current patch is untouched.
    fn import(&mut self, path: &std::path::Path, port: &dyn HostPort) {
        match library::load(path) {
            Ok(preset) => {
                self.apply_patch(port, &preset.params, format!("Loaded {}", preset.name));
                // A pending "Overwrite" question belonged to the sound that was just replaced.
                self.confirm_overwrite = false;
            }
            Err(e) => self.status = format!("{}: {e}", path.display()),
        }
    }
}

/// Fundamental of MIDI key `key` in hertz (for callers that show notes).
pub fn key_hz(key: u8) -> f64 {
    note_hz(key as f64, 0.0)
}

/// Rectangle helper for tests: the area a picture of `size` would get at the origin.
pub fn picture_rect(size: Vec2) -> Rect {
    Rect::from_min_size(egui::Pos2::ZERO, size)
}
