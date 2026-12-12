//! MB-08: the shared editor, driven through real pointer and keyboard input
//! against a recording control port.
//!
//! The function under test is the one the embedded window runs every frame
//! (`EditorUi::draw`). Meter values shown in these tests come from a real
//! engine render, never from invented numbers. Embedding in a native window
//! is tested in the adapter crates.

use egui::accesskit::Role;
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;
use mb_core::engine::{Engine, Meter, PrepareSpec};
use mb_core::midi::{EventBuffer, EventKind};
use mb_core::params::{ParamId as P, ParamValues, DESCRIPTORS};
use mb_core::presets::{FACTORY, PHI};
use mb_core::spectrum::{Snapshot, TreeParams, Voicing};
use mb_core::state::Preset;
use mb_editor::port::well_formed;
use mb_editor::ui::{ADVANCED, ENVELOPE, PREVIEW_HZ, PREVIEW_SAMPLE_RATE, PRIMARY};
use mb_editor::views::{self, NodeState};
use mb_editor::{EditorUi, HostPort, LoopbackPort, PortEvent};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;

struct Fixture {
    ui: EditorUi,
    port: Arc<LoopbackPort>,
}

impl Fixture {
    fn new(with_meter: bool) -> Fixture {
        let mut ui = EditorUi::new();
        ui.preset_dir = None;
        Fixture { ui, port: Arc::new(LoopbackPort::new(&ParamValues::default(), with_meter)) }
    }
}

fn harness_with(fx: Fixture, w: f32, h: f32, ppp: f32) -> Harness<'static, Fixture> {
    // 50 ms per frame, so two clicks a few frames apart are a double click.
    let mut h = Harness::builder()
        .with_size(egui::vec2(w, h))
        .with_pixels_per_point(ppp)
        .with_step_dt(0.05)
        .build_ui_state(|ui, fx: &mut Fixture| fx.ui.draw(ui, fx.port.as_ref()), fx);
    h.run();
    h
}

/// Tall enough that nothing needs scrolling.
fn harness(fx: Fixture) -> Harness<'static, Fixture> {
    harness_with(fx, 1100.0, 1300.0, 1.0)
}

fn value(h: &Harness<'_, Fixture>, id: P) -> f64 {
    h.state().port.param(id)
}

fn values(h: &Harness<'_, Fixture>) -> ParamValues {
    h.state().port.params.snapshot()
}

fn sets(events: &[PortEvent]) -> Vec<P> {
    let mut ids: Vec<P> = Vec::new();
    for e in events {
        if let PortEvent::Set(id, _) = e {
            if !ids.contains(id) {
                ids.push(*id);
            }
        }
    }
    ids
}

fn begins(events: &[PortEvent]) -> usize {
    events.iter().filter(|e| matches!(e, PortEvent::Begin(_))).count()
}

fn press(h: &mut Harness<'_, Fixture>, at: egui::Pos2) {
    h.hover_at(at);
    h.run();
    h.drag_at(at);
    h.run();
}

fn move_to(h: &mut Harness<'_, Fixture>, from: egui::Pos2, to: egui::Pos2) {
    for k in 1..=6 {
        h.hover_at(from + (to - from) * (k as f32 / 6.0));
        h.run();
    }
}

fn release(h: &mut Harness<'_, Fixture>, at: egui::Pos2) {
    h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
    h.run();
    h.remove_cursor();
    h.run();
}

/// Presses, moves and releases the primary button, running frames between.
fn drag(h: &mut Harness<'_, Fixture>, from: egui::Pos2, to: egui::Pos2) {
    press(h, from);
    move_to(h, from, to);
    release(h, to);
}

fn slider_points(h: &Harness<'_, Fixture>, label: &str, a: f32, b: f32) -> (egui::Pos2, egui::Pos2) {
    let rect = h.get_by_role_and_label(Role::Slider, label).rect();
    (egui::pos2(rect.left() + rect.width() * a, rect.center().y), egui::pos2(rect.left() + rect.width() * b, rect.center().y))
}

fn choose_preset(h: &mut Harness<'_, Fixture>, name: &str) {
    for _ in 0..3 {
        if h.query_by_label(name).is_some() {
            break;
        }
        h.get_by_role(Role::ComboBox).click();
        h.run();
    }
    h.get_by_label(name).click();
    h.run();
}

fn open_advanced(h: &mut Harness<'_, Fixture>) {
    h.get_by_label("Advanced").click();
    h.run();
}

fn has_text(h: &Harness<'_, Fixture>, needle: &str) -> bool {
    h.query_all_by_label_contains(needle).next().is_some()
}

#[test]
fn one_screen_shows_every_primary_control_and_advanced_is_a_disclosure() {
    let mut h = harness(Fixture::new(true));
    for id in PRIMARY.iter().chain(ENVELOPE.iter()).chain([P::GainDb].iter()) {
        h.get_by_role_and_label(Role::Slider, id.desc().label);
    }
    for pick in ["Ratio 1.5", "Ratio φ", "Ratio 2", "Ratio 3"] {
        h.get_by_label(pick);
    }
    h.get_by_role_and_label(Role::ComboBox, "Preset: Custom patch");
    h.get_by_label("<");
    h.get_by_label(">");
    h.get_by_label("Save / Load");
    for picture in ["Spectral tree", "Spectrum", "Model waveform"] {
        h.get_by_label(picture);
    }
    assert!(has_text(&h, "Not the live output"), "the waveform is labelled as a model");
    // Advanced controls are not on screen until the section is opened.
    for id in ADVANCED {
        assert!(h.query_by_role_and_label(Role::Slider, id.desc().label).is_none(), "{:?} visible before the disclosure", id);
    }
    open_advanced(&mut h);
    // Now every one of the 18 parameters has a control.
    for d in DESCRIPTORS.iter() {
        h.get_by_role_and_label(Role::Slider, d.label);
    }
    assert_eq!(PRIMARY.len() + ENVELOPE.len() + ADVANCED.len() + 1, DESCRIPTORS.len(), "no parameter is left without a place");
    // Nothing was sent to the host by drawing or by opening the section.
    assert!(h.state().port.take_events().is_empty());
}

#[test]
fn the_minimum_size_and_high_dpi_keep_every_control_reachable() {
    for (w, hgt, ppp) in [(700.0, 480.0, 1.0), (700.0, 480.0, 2.0), (900.0, 600.0, 1.5), (1800.0, 1200.0, 1.0)] {
        let mut h = harness_with(Fixture::new(true), w, hgt, ppp);
        open_advanced(&mut h);
        for d in DESCRIPTORS.iter() {
            let node = h.get_by_role_and_label(Role::Slider, d.label);
            assert!(node.rect().width() > 20.0, "{w}x{hgt}@{ppp}: {} collapsed", d.label);
        }
        h.get_by_role(Role::ComboBox);
        // A control that is below the fold can be scrolled into view and used.
        for _ in 0..40 {
            let rect = h.get_by_role_and_label(Role::Slider, "Depth LFO Amount").rect();
            if rect.bottom() < hgt - 24.0 && rect.right() < w - 24.0 {
                break;
            }
            let delta = if rect.bottom() >= hgt - 24.0 { egui::vec2(0.0, -40.0) } else { egui::vec2(-40.0, 0.0) };
            h.hover_at(egui::pos2(w / 2.0, hgt / 2.0));
            h.event(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta,
                phase: egui::TouchPhase::Move,
                modifiers: egui::Modifiers::NONE,
                source: egui::MouseWheelSource::Wheel,
            });
            h.run_steps(8); // the scroll animates over a few frames
            h.remove_cursor();
            h.run_steps(2);
        }
        let before = value(&h, P::DepthLfoAmount);
        let (from, to) = slider_points(&h, "Depth LFO Amount", 0.1, 0.9);
        drag(&mut h, from, to);
        assert!(value(&h, P::DepthLfoAmount) > before + 0.5, "{w}x{hgt}@{ppp}: the scrolled-to slider did not respond");
    }
}

#[test]
fn dragging_a_slider_is_exactly_one_gesture() {
    let mut h = harness(Fixture::new(true));
    let before = value(&h, P::Decay);
    let (from, to) = slider_points(&h, "Decay", 0.3, 0.9);
    drag(&mut h, from, to);
    let events = h.state().port.take_events();
    assert!(well_formed(&events), "{events:?}");
    assert_eq!(events.first(), Some(&PortEvent::Begin(P::Decay)));
    assert_eq!(events.last(), Some(&PortEvent::End(P::Decay)));
    assert_eq!(begins(&events), 1, "one gesture for the whole drag");
    assert!(events.iter().filter(|e| matches!(e, PortEvent::Set(..))).count() >= 3);
    assert_eq!(sets(&events), vec![P::Decay], "no other parameter was touched");
    let after = value(&h, P::Decay);
    assert!(after > before + 0.1 && after <= 0.9, "{before} -> {after}");
    assert!(h.state().ui.dragging().is_none());
    // The value text follows.
    assert!(has_text(&h, &P::Decay.desc().format_plain(after)));
}

#[test]
fn clicks_keys_and_double_clicks_are_complete_edits() {
    let mut h = harness(Fixture::new(true));
    // A click on the track.
    let rect = h.get_by_role_and_label(Role::Slider, "Spread").rect();
    let at = egui::pos2(rect.left() + rect.width() * 0.8, rect.center().y);
    h.hover_at(at);
    h.run();
    h.drag_at(at);
    h.run();
    release(&mut h, at);
    let events = h.state().port.take_events();
    assert!(well_formed(&events) && !events.is_empty(), "{events:?}");
    assert!(value(&h, P::Spread) > 0.6);

    // Keyboard: focus the slider and step it with the arrow keys.
    h.get_by_role_and_label(Role::Slider, "Depth").focus();
    h.run();
    let before = value(&h, P::Depth);
    h.key_press(egui::Key::ArrowRight);
    h.run();
    h.key_press(egui::Key::ArrowRight);
    h.run();
    let up = value(&h, P::Depth);
    assert!(up > before, "arrow right raises the focused slider: {before} -> {up}");
    h.key_press(egui::Key::ArrowLeft);
    h.run();
    assert!(value(&h, P::Depth) < up);
    let events = h.state().port.take_events();
    assert!(well_formed(&events), "{events:?}");
    assert_eq!(begins(&events), 3, "each key step is its own complete gesture");
    assert_eq!(sets(&events), vec![P::Depth]);

    // Tab moves the focus to another control.
    h.key_press(egui::Key::Tab);
    h.run();
    assert!(!h.get_by_role_and_label(Role::Slider, "Depth").is_focused());

    // Double click on a control's name: back to the default.
    h.state().port.host_sets(P::Offset, 0.2);
    h.run();
    h.state().port.take_events();
    let at = h.get_by_role_and_label(Role::Label, "Offset").rect().center();
    h.hover_at(at);
    h.step();
    for _ in 0..2 {
        // Single frames (50 ms each): the two clicks are 100 ms apart.
        h.drag_at(at);
        h.step();
        h.event(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
    }
    h.run();
    assert_eq!(value(&h, P::Offset), P::Offset.desc().default, "double click restores the default");
    let events = h.state().port.take_events();
    assert_eq!(events, vec![PortEvent::Begin(P::Offset), PortEvent::Set(P::Offset, 1.0), PortEvent::End(P::Offset)]);
    // A single click on the name does nothing.
    h.get_by_role_and_label(Role::Label, "Decay").click();
    h.run();
    assert!(h.state().port.take_events().is_empty());
}

#[test]
fn ratio_quick_picks_set_exact_values() {
    let mut h = harness(Fixture::new(true));
    for (label, want) in [("Ratio 1.5", 1.5), ("Ratio φ", PHI), ("Ratio 3", 3.0), ("Ratio 2", 2.0)] {
        h.get_by_label(label).click();
        h.run();
        assert_eq!(value(&h, P::Ratio), want, "{label}");
        assert_eq!(
            h.state().port.take_events(),
            vec![PortEvent::Begin(P::Ratio), PortEvent::Set(P::Ratio, want), PortEvent::End(P::Ratio)]
        );
    }
}

#[test]
fn choosing_presets_reports_exactly_the_changed_parameters() {
    let mut h = harness(Fixture::new(true));
    for name in ["Obsidian Bell", "Golden Spiral", "Pure Origin"] {
        let before = values(&h);
        choose_preset(&mut h, name);
        let preset = FACTORY.iter().find(|p| p.name == name).unwrap().values();
        let events = h.state().port.take_events();
        assert!(well_formed(&events), "{events:?}");
        let changed: Vec<P> = P::ALL.iter().copied().filter(|id| before.get(*id) != preset.get(*id)).collect();
        assert_eq!(sets(&events), changed, "{name}: every changed parameter is reported once, nothing else");
        assert_eq!(begins(&events), changed.len());
        assert_eq!(values(&h), preset, "{name}: exact factory data");
        assert!(has_text(&h, &format!("Loaded {name}")));
        h.get_by_role_and_label(Role::ComboBox, &format!("Preset: {name}"));
    }
    // Previous / next walk the factory list and wrap.
    h.get_by_label("<").click();
    h.run();
    assert_eq!(values(&h), FACTORY[11].values(), "previous from the first preset wraps to the last");
    h.get_by_label(">").click();
    h.run();
    assert_eq!(values(&h), FACTORY[0].values());
    h.get_by_label(">").click();
    h.run();
    assert_eq!(values(&h), FACTORY[1].values());
    // Selecting the preset that is already loaded sends nothing.
    h.state().port.take_events();
    choose_preset(&mut h, FACTORY[1].name);
    assert!(h.state().port.take_events().is_empty());
    // An edit makes it a custom patch; the selector says so.
    let (from, to) = slider_points(&h, "Decay", 0.2, 0.8);
    drag(&mut h, from, to);
    h.get_by_role_and_label(Role::ComboBox, "Preset: Custom patch");
}

#[test]
fn host_automation_and_restores_show_up_and_are_never_echoed() {
    let mut h = harness(Fixture::new(true));
    h.state().port.host_sets(P::Ratio, 2.75);
    h.state().port.host_sets(P::Attack, 1.5);
    h.run();
    h.run();
    assert!(h.state().port.take_events().is_empty(), "a host change must not come back as an edit");
    assert!(has_text(&h, "2.750"), "the read-out follows the host");
    assert!(has_text(&h, "1.500 s"));
    h.get_by_role_and_label(Role::ComboBox, "Preset: Custom patch");
    assert_eq!(h.state().ui.view().unwrap().snapshot.voicing.tree.ratio, 2.75, "and so do the pictures");
    // A whole-state restore.
    let restored = FACTORY[4].values();
    h.state().port.host_restores(&restored);
    h.run();
    assert!(h.state().port.take_events().is_empty());
    assert!(has_text(&h, "The host restored a state"));
    assert_eq!(h.state().ui.view().unwrap().snapshot.voicing.depth, restored.get(P::Depth));
}

#[test]
fn a_restore_during_a_drag_ends_the_gesture_and_wins() {
    let mut h = harness(Fixture::new(true));
    let (from, to) = slider_points(&h, "Decay", 0.2, 0.9);
    press(&mut h, from);
    let mid = from + (to - from) * 0.5;
    move_to(&mut h, from, mid);
    assert_eq!(h.state().ui.dragging(), Some(P::Decay));
    // The host restores a state while the button is still down.
    let restored = ParamValues::default().with(P::Decay, 0.123);
    h.state().port.host_restores(&restored);
    h.run();
    let so_far = h.state().port.take_events();
    assert_eq!(so_far.last(), Some(&PortEvent::End(P::Decay)), "the open gesture is ended at once");
    assert!(well_formed(&so_far));
    // The user keeps moving and then lets go: the abandoned drag sends nothing more.
    move_to(&mut h, mid, to);
    release(&mut h, to);
    assert!(h.state().port.take_events().is_empty(), "the rest of an interrupted drag is ignored");
    assert_eq!(value(&h, P::Decay), 0.123, "the restored value stands");
    // A new drag works normally again.
    let (from, to) = slider_points(&h, "Decay", 0.2, 0.9);
    drag(&mut h, from, to);
    let events = h.state().port.take_events();
    assert!(well_formed(&events) && begins(&events) == 1);
    assert!(value(&h, P::Decay) > 0.5);
}

#[test]
fn a_full_edit_queue_is_visible_and_breaks_nothing() {
    let mut h = harness(Fixture::new(true));
    h.state().port.refuse.store(true, Ordering::Relaxed);
    let before = values(&h);
    let (from, to) = slider_points(&h, "Decay", 0.2, 0.9);
    drag(&mut h, from, to);
    h.get_by_label("Ratio 3").click();
    h.run();
    assert!(h.state().port.take_events().is_empty(), "a refused gesture sends no values and no end");
    assert_eq!(values(&h), before);
    assert!(has_text(&h, "not taking edits"), "the user is told");
    assert!(has_text(&h, "edit(s) rejected"), "and the count stays visible");
    // The queue may have room for a gesture's begin and end but not its value:
    // that preset is not loaded either.
    h.state().port.refuse.store(false, Ordering::Relaxed);
    h.state().port.refuse_values.store(true, Ordering::Relaxed);
    choose_preset(&mut h, "Glass Cathedral");
    assert_eq!(values(&h), before);
    assert!(!has_text(&h, "Loaded Glass Cathedral"), "a patch whose values were refused must not be reported as loaded");
    assert!(has_text(&h, "Not loaded completely"));
    h.state().port.refuse_values.store(false, Ordering::Relaxed);
    let _ = h.state().port.take_events();
    h.state().port.refuse.store(true, Ordering::Relaxed);
    // A preset chosen now is not applied, and the editor does not claim it was.
    choose_preset(&mut h, "Obsidian Bell");
    assert_eq!(values(&h), before);
    assert!(!has_text(&h, "Loaded Obsidian Bell"), "a patch that was refused must not be reported as loaded");
    assert!(has_text(&h, "Not loaded completely"));
    // When the plugin takes edits again, the editor works again.
    h.state().port.refuse.store(false, Ordering::Relaxed);
    let (from, to) = slider_points(&h, "Decay", 0.2, 0.9);
    drag(&mut h, from, to);
    let events = h.state().port.take_events();
    assert!(well_formed(&events) && begins(&events) == 1, "{events:?}");
}

#[test]
fn closing_in_the_middle_of_a_drag_ends_the_gesture() {
    let mut h = harness(Fixture::new(true));
    let (from, to) = slider_points(&h, "Spread", 0.2, 0.9);
    press(&mut h, from);
    move_to(&mut h, from, to);
    let port = h.state().port.clone();
    h.state_mut().ui.closing(port.as_ref());
    let events = port.take_events();
    assert!(well_formed(&events), "the host is not left with an open gesture: {events:?}");
    assert_eq!(events.last(), Some(&PortEvent::End(P::Spread)));
    // Closing with nothing open sends nothing.
    h.state_mut().ui.closing(port.as_ref());
    assert!(port.take_events().is_empty());
}

fn expected_snapshot(v: &ParamValues, f0: f64, fs: f64) -> Snapshot {
    Snapshot::new(
        &Voicing {
            tree: TreeParams { ratio: v.get(P::Ratio), offset: v.get(P::Offset), branch: v.get(P::BranchMix), decay: v.get(P::Decay) },
            depth: v.get(P::Depth),
            dispersion: v.get(P::Dispersion),
            spread: v.get(P::Spread),
        },
        f0,
        fs,
    )
}

#[test]
fn the_pictures_are_the_spectrum_math_of_the_real_parameter_values() {
    let mut h = harness(Fixture::new(true));
    for preset in FACTORY.iter() {
        h.state().port.host_restores(&preset.values());
        h.run();
        let view = h.state().ui.view().expect("a view model").clone();
        let want = expected_snapshot(&preset.values(), PREVIEW_HZ, PREVIEW_SAMPLE_RATE);
        assert_eq!(view.snapshot, want, "{}: the editor's snapshot is not the engine's math for these values", preset.name);
        assert!(!view.live);
        assert_eq!(view.audible, want.audible_count());
        assert_eq!(view.masked, want.masked_count());
        // Header text states the same numbers.
        assert!(has_text(&h, &format!("{} partials audible, {} masked", want.audible_count(), want.masked_count())), "{}", preset.name);
        assert!(has_text(&h, "preview at A4"));

        // Tree: one node per partial, silent exactly where the math says so.
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400.0, 240.0));
        let nodes = views::tree_nodes(&view.snapshot, rect);
        for (i, node) in nodes.iter().enumerate() {
            let p = &want.partials[i];
            assert_eq!(node.state == NodeState::Silent, p.gate <= 0.0 || p.w <= 0.0, "{} node {i}", preset.name);
            assert_eq!(node.state == NodeState::Masked, p.gate > 0.0 && p.w > 0.0 && p.mask < 1.0, "{} node {i}", preset.name);
            assert!(rect.contains(node.pos));
            if i > 0 {
                let up = nodes[(i - 1) / 2];
                assert!(node.pos.y > up.pos.y, "children are below their parent");
                assert_eq!(node.pos.x < up.pos.x, i % 2 == 1, "left children are to the left");
            }
        }
        // Larger weight, wider branch; larger amplitude, larger node.
        for a in 1..63 {
            for b in 1..63 {
                let (pa, pb) = (&want.partials[a], &want.partials[b]);
                if pa.w * pa.gate > pb.w * pb.gate + 1e-9 {
                    assert!(nodes[a].branch_width > nodes[b].branch_width);
                }
                if pa.amp > pb.amp + 1e-9 && pb.amp > 0.0 {
                    assert!(nodes[a].radius > nodes[b].radius);
                }
            }
        }

        // Spectrum: one bar per distinct frequency, at the analytic level, ordered by frequency.
        for log in [true, false] {
            let bars = views::spectrum_bars(&view.snapshot, rect, log);
            let lines = want.lines(1e-6);
            assert_eq!(bars.len(), lines.len());
            assert_eq!(bars.iter().map(|b| b.count).sum::<usize>(), want.audible_count(), "coinciding partials are drawn once");
            for (bar, line) in bars.iter().zip(lines.iter()) {
                assert_eq!(bar.freq, line.freq);
                let mid = ((line.left.0 + line.right.0) / 2.0).hypot((line.left.1 + line.right.1) / 2.0) * std::f64::consts::SQRT_2;
                assert!((bar.db - 20.0 * mid.max(1e-12).log10()).abs() < 1e-9);
                assert!(bar.x >= rect.left() && bar.x <= rect.right() && bar.top >= rect.top() && bar.top <= rect.bottom());
            }
            assert!(bars.windows(2).all(|w| w[1].x >= w[0].x), "bars are in frequency order");
            // Louder is taller.
            for a in bars.iter() {
                for b in bars.iter() {
                    if a.db > b.db + 0.01 && b.db > views::SPECTRUM_FLOOR_DB {
                        assert!(a.top < b.top);
                    }
                }
            }
        }
        // Waveform: the model's own samples.
        let (l, r) = want.waveform(views::wave_frames(&want));
        assert_eq!(view.wave.len(), l.len());
        for n in 0..l.len() {
            assert_eq!(view.wave[n], (l[n] + r[n]) * 0.5 * std::f32::consts::SQRT_2, "{} sample {n}", preset.name);
        }
        assert!(view.wave.iter().all(|v| v.abs() <= 1.0001), "a voice never exceeds full scale");
    }
    // The log axis starts at 20 Hz and both axes end at half the sample rate.
    assert_eq!(views::freq_to_unit(20.0, 48_000.0, true), 0.0);
    assert_eq!(views::freq_to_unit(24_000.0, 48_000.0, true), 1.0);
    assert_eq!(views::freq_to_unit(12_000.0, 48_000.0, false), 0.5);
}

#[test]
fn moving_a_control_moves_the_pictures() {
    let mut h = harness(Fixture::new(true));
    let before = h.state().ui.view().unwrap().clone();
    assert_eq!(before.audible, 15, "default patch: depth 3 at A4, 1+2+4+8 partials");
    let (from, to) = slider_points(&h, "Depth", 0.6, 1.0);
    drag(&mut h, from, to);
    let after = h.state().ui.view().unwrap().clone();
    assert_eq!(value(&h, P::Depth), 5.0);
    assert_eq!(after.snapshot.voicing.depth, 5.0);
    assert!(after.audible > before.audible, "more depth, more partials: {} -> {}", before.audible, after.audible);
    assert_ne!(after.wave, before.wave);
    // At ratio 3 and full depth the top level passes 0.40 fs at A4/48 kHz: masked partials are counted and shown.
    h.get_by_label("Ratio 3").click();
    h.run();
    let bright = h.state().ui.view().unwrap().clone();
    assert!(bright.masked > 0, "partials above the mask are reported");
    assert!(has_text(&h, &format!("{} masked", bright.masked)));
    assert!(has_text(&h, "one fundamental period repeats"), "integer ratio and offset: periodic, and the label says so");
    h.get_by_label("Ratio φ").click();
    h.run();
    assert!(has_text(&h, "not periodic"), "the golden ratio is not periodic, and the label says so");
}

#[test]
fn meters_and_the_live_view_show_real_engine_telemetry_or_say_there_is_none() {
    let mut h = harness(Fixture::new(true));
    // No audio has run yet: the editor says so instead of guessing.
    h.get_by_label("Meters: audio not running");
    assert!(!h.state().ui.meter_live());

    // Drive a real engine the way an adapter would and publish its meter.
    let patch = values(&h).with(P::GainDb, 0.0).with(P::DepthLfoAmount, 1.0).with(P::DepthLfoRate, 5.0);
    h.state().port.host_restores(&patch);
    let mut engine = Engine::new(PrepareSpec { sample_rate: 96_000.0, max_block: 512 }, &patch).unwrap();
    let mut events = EventBuffer::new();
    for id in 0..16 {
        events.push(0, EventKind::NoteOn { channel: 0, key: 57, note_id: id, velocity: 1.0 });
    }
    let (mut l, mut r) = (vec![0.0f32; 512], vec![0.0f32; 512]);
    let mut published = None;
    for _ in 0..40 {
        engine.process_block(&events, &mut l, &mut r);
        events.clear();
        let m = engine.take_meter();
        h.state().port.meter.as_ref().unwrap().publish(&m);
        published = Some(m);
        h.run();
    }
    let m = published.unwrap();
    assert!(h.state().ui.meter_live());
    assert!(m.pre_peak > 0.85 && m.voices == 16, "the fixture really drives the ceiling: {m:?}");
    assert!(has_text(&h, "Voices 16/16"));
    assert!(has_text(&h, "Ceiling active"), "the protection indicator reflects the real pre-ceiling level");
    assert!(h.query_by_label("Meters: audio not running").is_none());
    // The pictures now follow the playing note and the engine's effective controls.
    let view = h.state().ui.view().unwrap().clone();
    assert!(view.live);
    assert!((view.snapshot.fundamental - 220.0).abs() < 0.01, "A3 is playing: {}", view.snapshot.fundamental);
    assert_eq!(view.snapshot.sample_rate, 96_000.0, "the mask is drawn for the real sample rate");
    assert_eq!(view.snapshot.voicing.depth, m.depth as f64, "depth including the LFO, from telemetry");
    assert!(has_text(&h, "playing"));

    // The audio thread stops publishing: after a while the editor says so and returns to the preview.
    for _ in 0..60 {
        h.run_steps(1);
    }
    assert!(!h.state().ui.meter_live());
    h.get_by_label("Meters: audio not running");
    let view = h.state().ui.view().unwrap().clone();
    assert!(!view.live && view.snapshot.fundamental == PREVIEW_HZ);

    // An instance without a telemetry path says that, and shows no meter.
    let h2 = harness(Fixture::new(false));
    h2.get_by_label("Meters unavailable in this host");
    assert!(h2.query_by_label_contains("Voices").is_none());
}

#[test]
fn diagnostics_from_the_engine_are_shown_not_hidden() {
    let mut h = harness(Fixture::new(true));
    let mut engine = Engine::new(PrepareSpec { sample_rate: 48_000.0, max_block: 64 }, &ParamValues::default()).unwrap();
    let mut events = EventBuffer::new();
    for key in 0..40u8 {
        events.push(0, EventKind::NoteOn { channel: 0, key: 40 + key, note_id: -1, velocity: 1.0 });
        // 24 steals
    }
    events.push_checked(0, EventKind::note_on(99, 60, -1, 1.0)); // malformed
    let (mut l, mut r) = (vec![0.0f32; 64], vec![0.0f32; 64]);
    engine.process_block(&events, &mut l, &mut r);
    h.state().port.meter.as_ref().unwrap().publish(&engine.take_meter());
    h.run();
    assert!(has_text(&h, "24 voice(s) stolen"));
    assert!(has_text(&h, "1 malformed event(s) ignored"));
    // Every counter of the engine has a line (ADR 0002: no silent degradation).
    let all = Meter { faults: 2, event_overflows: 3, ledger_overflows: 4, note_ends_dropped: 5, ..Meter::default() };
    h.state().port.meter.as_ref().unwrap().publish(&all);
    h.run();
    for line in ["2 internal fault(s)", "3 block(s) carried too many events", "4 note overflow(s)", "5 note end(s) were not collected"] {
        assert!(has_text(&h, line), "missing: {line}");
    }
    // And the reports of editor edits a host kept refusing (a port that counts them).
    struct Refusing(LoopbackPort);
    impl HostPort for Refusing {
        fn param(&self, id: P) -> f64 {
            self.0.param(id)
        }
        fn begin(&self, id: P) -> bool {
            self.0.begin(id)
        }
        fn set(&self, id: P, plain: f64) {
            self.0.set(id, plain)
        }
        fn end(&self, id: P) {
            self.0.end(id)
        }
        fn meter(&self) -> Option<Option<(Meter, u32)>> {
            self.0.meter()
        }
        fn restore_generation(&self) -> u32 {
            self.0.restore_generation()
        }
        fn rejected_edits(&self) -> u64 {
            self.0.rejected_edits()
        }
        fn refused_reports(&self) -> u64 {
            7
        }
    }
    let port = Refusing(LoopbackPort::new(&ParamValues::default(), true));
    let mut ui = EditorUi::new();
    ui.preset_dir = None;
    let mut h = Harness::builder().with_size(egui::vec2(1100.0, 1300.0)).build_ui_state(|ui, ed: &mut EditorUi| ed.draw(ui, &port), ui);
    h.run();
    assert!(h.query_all_by_label_contains("7 gesture report(s) dropped").next().is_some(), "the refused reports are shown");
}

#[test]
fn a_reopened_editor_shows_no_meter_until_it_has_a_complete_reading() {
    // The meter outlives the editor window. An editor opened later, whose
    // first reading finds the audio thread in the middle of a publish, must
    // not show an empty set of numbers as live data.
    let h = harness(Fixture::new(true));
    let port = h.state().port.clone();
    let m = Meter { voices: 5, fundamental: 220.0, sample_rate: 48_000.0, ..Meter::default() };
    for _ in 0..3 {
        port.meter.as_ref().unwrap().publish(&m);
    }
    drop(h);
    port.meter_busy.store(true, Ordering::Relaxed);
    let mut ui = EditorUi::new();
    ui.preset_dir = None;
    let mut h = harness(Fixture { ui, port: port.clone() });
    for _ in 0..3 {
        h.run_steps(1);
    }
    assert!(!h.state().ui.meter_live(), "no complete reading yet");
    h.get_by_label("Meters: audio not running");
    assert!(!has_text(&h, "Voices 0/16"));
    // Once a complete reading arrives, it is shown.
    port.meter_busy.store(false, Ordering::Relaxed);
    port.meter.as_ref().unwrap().publish(&m);
    h.run_steps(1);
    assert!(h.state().ui.meter_live());
    assert!(has_text(&h, "Voices 5/16"));
}

#[test]
fn a_steady_level_is_shown_as_itself_and_the_ceiling_indicator_follows_the_knee() {
    // The engine reports the same peaks block after block: the read-out is
    // that level, not a decayed copy of it, and a pre-ceiling peak just
    // above the knee (0.85) reads as "active".
    let mut h = harness(Fixture::new(true));
    let steady = Meter { peak_l: 0.5, peak_r: 0.25, pre_peak: 0.90, voices: 3, sample_rate: 48_000.0, ..Meter::default() };
    for _ in 0..12 {
        h.state().port.meter.as_ref().unwrap().publish(&steady);
        h.run_steps(1);
    }
    assert!(has_text(&h, "L  -6.0 dB"), "0.5 of full scale is -6.0 dB");
    assert!(has_text(&h, "R -12.0 dB"), "0.25 of full scale is -12.0 dB");
    assert!(has_text(&h, "Ceiling active"), "0.90 is above the knee");
    // Just below the knee it is idle.
    let below = Meter { pre_peak: 0.84, ..steady };
    for _ in 0..80 {
        h.state().port.meter.as_ref().unwrap().publish(&below);
        h.run_steps(1);
    }
    assert!(has_text(&h, "Ceiling idle"));
}

fn temp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("mb-editor-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

#[test]
fn presets_save_load_and_never_overwrite_silently() {
    let dir = temp_dir("presets");
    let mut fx = Fixture::new(true);
    fx.ui.preset_dir = Some(dir.clone());
    let mut h = harness(fx);
    h.get_by_label("Save / Load").click();
    h.run();
    h.get_by_label("No saved presets yet");

    // Shape a sound, name it, save it.
    h.get_by_label("Ratio 3").click();
    h.run();
    let saved = values(&h);
    h.get_by_role_and_label(Role::TextInput, "Save as").click();
    h.run();
    h.get_by_role_and_label(Role::TextInput, "Save as").type_text("Bright Thing");
    h.run();
    h.get_by_label("Save").click();
    h.run();
    let file = dir.join("Bright Thing.mandelbrotpreset");
    assert!(file.is_file(), "the preset file was written");
    assert_eq!(Preset::from_bytes(&std::fs::read(&file).unwrap()).unwrap(), Preset { name: "Bright Thing".into(), params: saved });
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no temporary file is left behind");

    // Change the sound; saving under the same name asks first and changes nothing.
    h.get_by_label("Ratio 1.5").click();
    h.run();
    h.get_by_label("Save").click();
    h.run();
    assert!(has_text(&h, "already exists"));
    assert_eq!(Preset::from_bytes(&std::fs::read(&file).unwrap()).unwrap().params, saved, "the existing preset is untouched");
    // The listed preset loads back: the ratio returns to 3, through gestures.
    h.state().port.take_events();
    h.get_by_label("Load Bright Thing").click();
    h.run();
    assert_eq!(values(&h), saved);
    let events = h.state().port.take_events();
    assert!(well_formed(&events) && sets(&events) == vec![P::Ratio], "{events:?}");
    // Saving again asks again; the explicit second click overwrites.
    h.get_by_label("Ratio 2").click();
    h.run();
    h.get_by_label("Save").click();
    h.run();
    assert!(has_text(&h, "already exists"));
    h.get_by_label("Overwrite").click();
    h.run();
    assert_eq!(Preset::from_bytes(&std::fs::read(&file).unwrap()).unwrap().params.get(P::Ratio), 2.0);

    // Loading a file by path; a broken file changes nothing and says why.
    let bad = dir.join("broken.mandelbrotpreset");
    std::fs::write(&bad, b"{ not a preset").unwrap();
    let before = values(&h);
    h.get_by_role_and_label(Role::TextInput, "Load file").click();
    h.run();
    h.get_by_role_and_label(Role::TextInput, "Load file").type_text(bad.to_str().unwrap());
    h.run();
    h.state().port.take_events();
    h.get_by_label("Load").click();
    h.run();
    assert_eq!(values(&h), before, "a rejected file leaves the patch alone");
    assert!(h.state().port.take_events().is_empty());
    assert!(has_text(&h, "not loaded"), "status: {}", h.state().ui.status);
    // An empty name is refused before anything is written.
    let mut fx = Fixture::new(true);
    fx.ui.preset_dir = Some(dir.clone());
    let mut h = harness(fx);
    h.get_by_label("Save / Load").click();
    h.run();
    h.get_by_label("Save").click();
    h.run();
    assert!(has_text(&h, "give the preset a name"));
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
    std::fs::remove_dir_all(&dir).unwrap();
}
