//! End to end tests: the real device actors driven by simulated hardware.
//!
//! Each test runs the full stack — channel, receiver handling, actor,
//! gestures, executor — against `hidpp::sim`, and records the input the
//! service would have sent to uinput.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use evdev::KeyCode as K;
use hidpp::receiver::ReceiverKind;
use hidpp::sim::{DeviceSpec, SimCommand, SimHandle, Topology};
use serde_json::json;
use tokio::sync::{broadcast, watch};

use crate::actions::exec::Executor;
use crate::config::ConfigStore;
use crate::devices::snapshot::DeviceSnapshot;
use crate::devices::{Command, DaemonEvent, DeviceMsg, Shared, node};
use crate::env::Desktop;
use crate::input::{Recorded, RecordingInput, SharedInput};
use crate::notify::Notifier;
use crate::window::ActiveApp;

const DIRECT: u8 = 0xFF;
const GESTURE: u16 = 0x00C3;
const BACK: u16 = 0x0053;

struct Harness {
    shared: Arc<Shared>,
    input: Arc<RecordingInput>,
    app: watch::Sender<ActiveApp>,
    present: watch::Sender<bool>,
    events: broadcast::Receiver<DaemonEvent>,
    _dir: tempfile::TempDir,
}

impl Harness {
    fn new() -> Harness {
        let dir = tempfile::tempdir().unwrap();
        let config = ConfigStore::open(dir.path().join("config.toml"));
        let input = Arc::new(RecordingInput::default());
        let (_desktop_tx, desktop_rx) = watch::channel(Desktop::Other);
        let executor = Executor::new(Some(input.clone() as SharedInput), None, desktop_rx.clone());
        let notifier = Notifier::new(None, desktop_rx);
        let (app, app_rx) = watch::channel(ActiveApp::default());
        let (present, present_rx) = watch::channel(true);
        let (events_tx, events) = broadcast::channel(512);
        let shared = Arc::new(Shared {
            config,
            executor,
            notifier,
            registry: Default::default(),
            events: events_tx,
            active_app: app_rx,
            present: present_rx,
            monitoring: AtomicBool::new(false),
            conflicts: Default::default(),
        });
        Harness { shared, input, app, present, events, _dir: dir }
    }

    fn sim(&self, topology: Topology) -> SimHandle {
        node::spawn_sim(self.shared.clone(), topology).unwrap()
    }

    /// Waits until a device with the given name is online and initialized.
    async fn device(&self, name: &str) -> DeviceSnapshot {
        self.eventually(|| {
            self.shared
                .registry
                .snapshots()
                .iter()
                .find(|s| s.name == name && s.online && !s.busy)
                .map(|s| (**s).clone())
        })
        .await
        .unwrap_or_else(|| panic!("{name} did not come online"))
    }

    async fn eventually<T>(&self, mut f: impl FnMut() -> Option<T>) -> Option<T> {
        for _ in 0..200 {
            if let Some(v) = f() {
                return Some(v);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        None
    }

    async fn command(&self, id: &str, command: serde_json::Value) {
        let command: Command = serde_json::from_value(command).unwrap();
        self.shared.command(id, command).await.unwrap();
    }

    /// Waits for recorded input to settle and returns it.
    async fn input(&self) -> Vec<Recorded> {
        let mut all = Vec::new();
        let mut quiet = 0;
        while quiet < 5 {
            tokio::time::sleep(Duration::from_millis(10)).await;
            let batch = self.input.take();
            if batch.is_empty() {
                quiet += 1;
            } else {
                quiet = 0;
                all.extend(batch);
            }
        }
        all
    }

    /// Lets the simulation and the actor process everything sent so far.
    async fn settle(&self) {
        tokio::time::sleep(Duration::from_millis(60)).await;
    }
}

fn tap(keys: &[K]) -> Vec<Recorded> {
    let mut v: Vec<Recorded> = keys.iter().map(|k| Recorded::Key(*k, true)).collect();
    v.extend(keys.iter().rev().map(|k| Recorded::Key(*k, false)));
    v
}

/// Raw counts for a distance in millimetres at 1000 DPI.
fn mm(v: f32) -> i16 {
    (v / 25.4 * 1000.0).round() as i16
}

#[tokio::test]
async fn first_connection_sets_up_gestures() {
    let h = Harness::new();
    let sim = h.sim(Topology::Direct(DeviceSpec::mx_master_3s()));
    let dev = h.device("MX Master 3S").await;
    assert_eq!(dev.id, "b034-5C8F7AF8");
    assert!(matches!(dev.config.bindings.buttons.get("gesture"), Some(crate::actions::Action::Gestures(_))));
    // The gesture button is diverted with raw XY; nothing else is touched.
    let state = sim.snapshot(DIRECT).await.unwrap();
    assert_eq!(state.reporting.get(&GESTURE), Some(&0x11));
    assert_eq!(state.reporting.get(&BACK).copied().unwrap_or(0), 0);
    assert!(!state.thumb_diverted);
}

#[tokio::test]
async fn gesture_directions_and_click() {
    let h = Harness::new();
    let sim = h.sim(Topology::Direct(DeviceSpec::mx_master_3s()));
    let dev = h.device("MX Master 3S").await;
    let keys = |k: &[&str]| json!({ "type": "keys", "keys": k });
    h.command(
        &dev.id,
        json!({ "command": "set-binding", "profile": null, "control": "gesture", "action": {
            "type": "gestures",
            "up": keys(&["KEY_LEFTMETA", "KEY_UP"]),
            "down": keys(&["KEY_LEFTMETA", "KEY_DOWN"]),
            "left": keys(&["KEY_LEFTMETA", "KEY_LEFT"]),
            "right": keys(&["KEY_LEFTMETA", "KEY_RIGHT"]),
            "click": keys(&["KEY_LEFTMETA"]),
            "threshold_mm": 5.0
        }}),
    )
    .await;

    // Hold, move 8 mm up in steps, release: one "up".
    sim.press(DIRECT, &[GESTURE]);
    sim.motion(DIRECT, 0, -1); // stale first report, ignored by design
    for _ in 0..8 {
        sim.motion(DIRECT, 0, mm(-1.0));
    }
    sim.release_all(DIRECT);
    assert_eq!(h.input().await, tap(&[K::KEY_LEFTMETA, K::KEY_UP]));

    // Press and release without moving: click.
    sim.press(DIRECT, &[GESTURE]);
    sim.release_all(DIRECT);
    assert_eq!(h.input().await, tap(&[K::KEY_LEFTMETA]));

    // Diagonal, mostly right.
    sim.press(DIRECT, &[GESTURE]);
    sim.motion(DIRECT, 0, 0);
    sim.motion(DIRECT, mm(7.0), mm(2.0));
    sim.release_all(DIRECT);
    assert_eq!(h.input().await, tap(&[K::KEY_LEFTMETA, K::KEY_RIGHT]));
}

#[tokio::test]
async fn pan_gesture_scrolls() {
    let h = Harness::new();
    let sim = h.sim(Topology::Direct(DeviceSpec::mx_master_3s()));
    let dev = h.device("MX Master 3S").await;
    h.command(
        &dev.id,
        json!({ "command": "set-binding", "control": "gesture", "action": { "type": "gestures", "mode": "pan" } }),
    )
    .await;
    sim.press(DIRECT, &[GESTURE]);
    sim.motion(DIRECT, 0, 0);
    for _ in 0..6 {
        sim.motion(DIRECT, 0, mm(1.0)); // move down: scroll down
    }
    sim.release_all(DIRECT);
    let input = h.input().await;
    let vertical: i32 = input.iter().map(|r| if let Recorded::Scroll(v, _) = r { *v } else { 0 }).sum();
    assert!((-250..=-230).contains(&vertical), "{input:?}");
    assert!(!input.iter().any(|r| matches!(r, Recorded::Key(..))), "pan must not click: {input:?}");
}

#[tokio::test]
async fn zoom_pinches_with_the_thumbwheel_and_gestures() {
    let h = Harness::new();
    let sim = h.sim(Topology::Direct(DeviceSpec::mx_master_3s()));
    let dev = h.device("MX Master 3S").await;
    let pinched = |input: &[Recorded]| -> f64 {
        input.iter().map(|r| if let Recorded::Pinch(f) = r { *f } else { 1.0 }).product()
    };

    h.command(&dev.id, json!({ "command": "set-thumbwheel", "binding": { "type": "zoom" } })).await;
    assert!(sim.snapshot(DIRECT).await.unwrap().thumb_diverted);
    // A third of a turn to the right (40 units, default direction -1) doubles the zoom.
    sim.send(SimCommand::Thumbwheel { slot: DIRECT, rotation: -40, status: 1, flags: 0 });
    sim.send(SimCommand::Thumbwheel { slot: DIRECT, rotation: 0, status: 3, flags: 0 });
    let input = h.input().await;
    assert!((pinched(&input) - 2.0).abs() < 1e-3, "{input:?}");
    assert_eq!(input.last(), Some(&Recorded::PinchEnd));

    h.command(
        &dev.id,
        json!({ "command": "set-binding", "control": "gesture", "action": { "type": "gestures", "mode": "zoom" } }),
    )
    .await;
    sim.press(DIRECT, &[GESTURE]);
    sim.motion(DIRECT, 0, 0);
    for _ in 0..6 {
        sim.motion(DIRECT, 0, mm(5.0)); // 30 mm down halves the zoom
    }
    sim.release_all(DIRECT);
    let input = h.input().await;
    assert!((pinched(&input) - 0.5).abs() < 0.01, "{input:?}");
    assert_eq!(input.last(), Some(&Recorded::PinchEnd));
    assert!(!input.iter().any(|r| matches!(r, Recorded::Key(..))), "zoom must not click: {input:?}");
}

#[tokio::test]
async fn remapped_button_holds_keys() {
    let h = Harness::new();
    let sim = h.sim(Topology::Direct(DeviceSpec::mx_master_3s()));
    let dev = h.device("MX Master 3S").await;
    h.command(
        &dev.id,
        json!({ "command": "set-binding", "control": "back", "action": { "type": "keys", "keys": ["KEY_LEFTCTRL", "KEY_Z"] } }),
    )
    .await;
    assert_eq!(sim.snapshot(DIRECT).await.unwrap().reporting.get(&BACK), Some(&0x01));
    sim.press(DIRECT, &[BACK]);
    assert_eq!(h.input().await, vec![Recorded::Key(K::KEY_LEFTCTRL, true), Recorded::Key(K::KEY_Z, true)]);
    sim.release_all(DIRECT);
    assert_eq!(h.input().await, vec![Recorded::Key(K::KEY_Z, false), Recorded::Key(K::KEY_LEFTCTRL, false)]);

    // Back to default: no longer diverted.
    h.command(&dev.id, json!({ "command": "set-binding", "control": "back", "action": null })).await;
    assert_eq!(sim.snapshot(DIRECT).await.unwrap().reporting.get(&BACK), Some(&0x00));
}

#[tokio::test(start_paused = true)]
async fn thumbwheel_momentum_runs_only_after_lift_and_stops_on_rebind() {
    let h = Harness::new();
    let sim = h.sim(Topology::Direct(DeviceSpec::mx_master_4()));
    let dev = h.device("MX Master 4").await;
    h.command(
        &dev.id,
        json!({"command":"set-thumbwheel", "binding":{
            "type":"scroll", "speed":0.25, "momentum":true
        }}),
    )
    .await;
    sim.send(SimCommand::Thumbwheel { slot: DIRECT, rotation: -12, status: 1, flags: 2 });
    let first = h.eventually(|| h.input.take().into_iter().next()).await;
    assert_eq!(first, Some(Recorded::Scroll(0, 60)));
    sim.send(SimCommand::Thumbwheel { slot: DIRECT, rotation: 0, status: 3, flags: 0 });
    let mut coast = Vec::new();
    h.eventually(|| {
        coast.extend(h.input.take());
        (coast.len() >= 2).then_some(())
    })
    .await
    .unwrap();
    assert!(coast.len() > 1 && coast.iter().all(|e| matches!(e, Recorded::Scroll(0, n) if *n > 0)));
    h.command(&dev.id, json!({"command":"set-thumbwheel","binding":null})).await;
    h.input.take();
    assert!(h.input().await.is_empty());
}

#[tokio::test(start_paused = true)]
async fn thumbwheel_vertical_contact() {
    let h = Harness::new();
    let sim = h.sim(Topology::Direct(DeviceSpec::mx_master_4()));
    let dev = h.device("MX Master 4").await;
    let bind = |axis| {
        json!({ "command": "set-thumbwheel", "binding": {
            "type": "scroll", "axis": axis, "speed": 0.25
        }})
    };
    h.command(&dev.id, bind("vertical")).await;
    // Normalize the simulated device's negative direction.
    let turn = |counts: i16, status, touch| {
        sim.send(SimCommand::Thumbwheel { slot: DIRECT, rotation: -counts, status, flags: if touch { 2 } else { 0 } })
    };
    turn(0, 0, true);
    turn(1, 1, true);
    turn(0, 3, true);
    assert_eq!(h.input().await, [Recorded::Scroll(5, 0)]);
    tokio::time::advance(Duration::from_secs(3)).await;
    turn(-1, 1, true);
    assert_eq!(h.input().await, [Recorded::Scroll(-5, 0)]);
    turn(0, 0, false);
    turn(1, 1, true);
    assert_eq!(h.input().await, [Recorded::Scroll(5, 0)]);
    turn(3, 2, true);
    assert_eq!(h.input().await, [Recorded::Scroll(15, 0)]);

    h.command(&dev.id, bind("horizontal")).await;
    turn(3, 1, true);
    assert_eq!(h.input().await, [Recorded::Scroll(0, 15)]);
    sim.send(SimCommand::PowerCycle { slot: DIRECT });
    for _ in 0..100 {
        if sim.snapshot(DIRECT).await.unwrap().thumb_diverted {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(sim.snapshot(DIRECT).await.unwrap().thumb_diverted);
    turn(-3, 1, true);
    assert_eq!(h.input().await, [Recorded::Scroll(0, -15)]);
}

#[tokio::test]
async fn thumbwheel_actions_and_scroll_speed() {
    let h = Harness::new();
    let sim = h.sim(Topology::Direct(DeviceSpec::mx_master_3s()));
    let dev = h.device("MX Master 3S").await;
    h.command(
        &dev.id,
        json!({ "command": "set-thumbwheel", "binding": {
            "type": "actions",
            "left": { "type": "builtin", "id": "volume-down" },
            "right": { "type": "builtin", "id": "volume-up" },
            "step_degrees": 30.0
        }}),
    )
    .await;
    assert!(sim.snapshot(DIRECT).await.unwrap().thumb_diverted);
    // 30 degrees is 10 diverted units; the MX Master's default direction is -1.
    sim.send(SimCommand::Thumbwheel { slot: DIRECT, rotation: -25, status: 1, flags: 0 });
    assert_eq!(h.input().await, [tap(&[K::KEY_VOLUMEUP]), tap(&[K::KEY_VOLUMEUP])].concat());
    sim.send(SimCommand::Thumbwheel { slot: DIRECT, rotation: 20, status: 1, flags: 0 });
    assert_eq!(h.input().await, [tap(&[K::KEY_VOLUMEDOWN]), tap(&[K::KEY_VOLUMEDOWN])].concat());

    // Inverted scrolling at double speed.
    h.command(&dev.id, json!({ "command": "set-settings", "settings": { "thumbwheel_invert": true } })).await;
    h.command(&dev.id, json!({ "command": "set-thumbwheel", "binding": { "type": "scroll", "speed": 2.0 } })).await;
    let state = sim.snapshot(DIRECT).await.unwrap();
    assert!(state.thumb_diverted && !state.thumb_inverted, "inverted in software while diverted");
    sim.send(SimCommand::Thumbwheel { slot: DIRECT, rotation: -10, status: 1, flags: 0 });
    let input = h.input().await;
    let horizontal: i32 = input.iter().map(|r| if let Recorded::Scroll(_, x) = r { *x } else { 0 }).sum();
    // 10 units = 1.5 native notches = 180 units, doubled and inverted.
    assert_eq!(horizontal, -360, "{input:?}");

    // Default again: the wheel goes back to native, keeping the inversion in the device.
    h.command(&dev.id, json!({ "command": "set-thumbwheel", "binding": null })).await;
    let state = sim.snapshot(DIRECT).await.unwrap();
    assert!(!state.thumb_diverted && state.thumb_inverted);
}

#[tokio::test]
async fn application_profiles_switch_bindings() {
    let h = Harness::new();
    let sim = h.sim(Topology::Direct(DeviceSpec::mx_master_3s()));
    let dev = h.device("MX Master 3S").await;
    let id = dev.id.clone();
    let profile = h
        .shared
        .command(
            &id,
            serde_json::from_value(json!({ "command": "add-profile", "name": "Firefox", "apps": ["firefox"] }))
                .unwrap(),
        )
        .await
        .unwrap();
    let profile = profile.as_str().unwrap().to_string();
    h.command(
        &id,
        json!({ "command": "set-binding", "profile": profile, "control": "back",
        "action": { "type": "keys", "keys": ["KEY_LEFTCTRL", "KEY_W"] } }),
    )
    .await;
    // Not focused yet: back is native, not diverted.
    assert_eq!(sim.snapshot(DIRECT).await.unwrap().reporting.get(&BACK).copied().unwrap_or(0), 0);

    h.app.send_replace(ActiveApp { app_id: "org.mozilla.firefox".into(), ..Default::default() });
    let active = h.eventually(|| h.shared.registry.snapshot(&id).and_then(|s| s.active_profile.clone())).await;
    assert_eq!(active.as_deref(), Some(profile.as_str()));
    h.settle().await;
    assert_eq!(sim.snapshot(DIRECT).await.unwrap().reporting.get(&BACK), Some(&0x01));
    sim.press(DIRECT, &[BACK]);
    sim.release_all(DIRECT);
    assert_eq!(h.input().await, tap(&[K::KEY_LEFTCTRL, K::KEY_W]));

    // Another application: the default bindings return.
    h.app.send_replace(ActiveApp { app_id: "org.kde.dolphin".into(), ..Default::default() });
    h.eventually(|| h.shared.registry.snapshot(&id).filter(|s| s.active_profile.is_none()).map(|_| ())).await.unwrap();
    h.settle().await;
    assert_eq!(sim.snapshot(DIRECT).await.unwrap().reporting.get(&BACK), Some(&0x00));
}

#[tokio::test]
async fn profile_change_waits_for_release() {
    let h = Harness::new();
    let sim = h.sim(Topology::Direct(DeviceSpec::mx_master_3s()));
    let dev = h.device("MX Master 3S").await;
    let id = dev.id.clone();
    let profile = h
        .shared
        .command(
            &id,
            serde_json::from_value(json!({ "command": "add-profile", "name": "Editor", "apps": ["editor"] })).unwrap(),
        )
        .await
        .unwrap();
    // In the editor the gesture button keeps its native behaviour.
    h.command(
        &id,
        json!({ "command": "set-binding", "profile": profile, "control": "gesture", "action": { "type": "default" } }),
    )
    .await;
    h.command(
        &id,
        json!({ "command": "set-binding", "control": "gesture", "action": {
        "type": "gestures", "up": { "type": "keys", "keys": ["KEY_F1"] }, "threshold_mm": 5.0 } }),
    )
    .await;
    // A gesture switches focus to the "editor" application while the button is held...
    sim.press(DIRECT, &[GESTURE]);
    sim.motion(DIRECT, 0, 0);
    sim.motion(DIRECT, 0, mm(-8.0));
    h.settle().await;
    h.app.send_replace(ActiveApp { app_id: "editor".into(), ..Default::default() });
    h.settle().await;
    // ...the gesture button stays diverted until it is released, so the release is not lost.
    assert_eq!(sim.snapshot(DIRECT).await.unwrap().reporting.get(&GESTURE), Some(&0x11));
    sim.release_all(DIRECT);
    assert_eq!(h.input().await, tap(&[K::KEY_F1]));
    h.settle().await;
    assert_eq!(sim.snapshot(DIRECT).await.unwrap().reporting.get(&GESTURE), Some(&0x00));
}

#[tokio::test]
async fn settings_are_applied_and_restored_after_power_cycle() {
    let h = Harness::new();
    let sim = h.sim(Topology::Direct(DeviceSpec::mx_master_3s()));
    let dev = h.device("MX Master 3S").await;
    h.command(
        &dev.id,
        json!({ "command": "set-settings", "settings": { "dpi": 1234, "smartshift": false, "invert_scroll": true } }),
    )
    .await;
    let state = sim.snapshot(DIRECT).await.unwrap();
    assert_eq!(state.dpi, 1250, "snapped to the 50 DPI step");
    assert_eq!(state.auto_disengage, 255);
    assert_eq!(state.hires_mode & 0x04, 0x04);
    let snap = h.shared.registry.snapshot(&dev.id).unwrap();
    assert_eq!(snap.config.settings.dpi, Some(1250));

    // The device forgets its diversions; the service puts them back.
    sim.send(SimCommand::PowerCycle { slot: DIRECT });
    for _ in 0..100 {
        if sim.snapshot(DIRECT).await.unwrap().reporting.get(&GESTURE) == Some(&0x11) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("gesture diversion was not restored");
}

#[tokio::test]
async fn extra_mouse_buttons_are_held_and_released() {
    let h = Harness::new();
    let sim = h.sim(Topology::Direct(DeviceSpec::mx_master_4()));
    let dev = h.device("MX Master 4").await;
    for (control, cid, button, code) in [
        ("gesture", GESTURE, "button-10", K::BTN_FORWARD),
        ("haptic-panel", 0x01A0, "button-11", K::BTN_BACK),
        ("gesture", GESTURE, "button-12", K::BTN_TASK),
    ] {
        h.command(
            &dev.id,
            json!({"command":"set-binding", "control":control,
            "action":{"type":"mouse", "button":button}}),
        )
        .await;
        sim.press(DIRECT, &[cid]);
        assert_eq!(h.input().await, [Recorded::Key(code, true)]);
        sim.release_all(DIRECT);
        assert_eq!(h.input().await, [Recorded::Key(code, false)]);
    }
}

#[tokio::test]
async fn wheel_modifier_tracks_the_held_button_and_restores_native_scroll() {
    let h = Harness::new();
    let sim = h.sim(Topology::Direct(DeviceSpec::mx_master_4()));
    let dev = h.device("MX Master 4").await;
    let bind = |action: serde_json::Value| {
        json!({"command":"set-binding","control":"haptic-panel",
        "action":action})
    };
    h.command(&dev.id, bind(json!({"type":"wheel-modifier","mode":"precision"}))).await;
    h.command(
        &dev.id,
        json!({"command":"set-settings","settings":{
            "hires_scroll":"free-spin","smartshift":false,"invert_scroll":true
        }}),
    )
    .await;
    let wheel = |delta| sim.send(SimCommand::Wheel { slot: DIRECT, delta });
    sim.press(DIRECT, &[0x01A0]);
    h.settle().await;
    assert_eq!(sim.snapshot(DIRECT).await.unwrap().hires_mode, 5);
    wheel(-1);
    assert_eq!(h.input().await, [Recorded::Scroll(30, 0)]);
    sim.send(SimCommand::Ratchet { slot: DIRECT, engaged: false });
    h.settle().await;
    assert_eq!(sim.snapshot(DIRECT).await.unwrap().hires_mode, 7);
    h.command(&dev.id, bind(json!(null))).await;
    wheel(1);
    assert_eq!(h.input().await, [Recorded::Scroll(-2, 0)]);
    sim.release_all(DIRECT);
    h.settle().await;
    assert_eq!(sim.snapshot(DIRECT).await.unwrap().hires_mode, 6);
    wheel(15);
    assert!(h.input().await.is_empty());
    h.command(
        &dev.id,
        json!({"command":"set-binding","control":"gesture",
        "action":{"type":"builtin","id":"wheel-zoom-toggle"}}),
    )
    .await;
    sim.press(DIRECT, &[GESTURE]);
    h.settle().await;
    wheel(15);
    assert_eq!(h.input().await, [Recorded::Pinch(1.1)]);
    h.present.send_replace(false);
    assert_eq!(h.input().await, [Recorded::PinchEnd]);
    assert_eq!(sim.snapshot(DIRECT).await.unwrap().hires_mode, 6);
}

#[tokio::test]
async fn inverted_main_wheel_keeps_its_direction_in_precision_and_custom_resolution() {
    let h = Harness::new();
    let sim = h.sim(Topology::Direct(DeviceSpec::mx_master_4()));
    let dev = h.device("MX Master 4").await;
    h.command(
        &dev.id,
        json!({"command":"set-binding","control":"haptic-panel",
        "action":{"type":"wheel-modifier","mode":"precision"}}),
    )
    .await;
    h.command(
        &dev.id,
        json!({"command":"set-settings","settings":{
            "invert_scroll":true,"hires_scroll":"free-spin","hires_scroll_units":8
        }}),
    )
    .await;
    let wheel = |delta| sim.send(SimCommand::Wheel { slot: DIRECT, delta });
    sim.press(DIRECT, &[0x01A0]);
    h.settle().await;
    wheel(1);
    assert_eq!(h.input().await, [Recorded::Scroll(-30, 0)]);
    sim.release_all(DIRECT);
    sim.send(SimCommand::Ratchet { slot: DIRECT, engaged: false });
    h.settle().await;
    wheel(-1);
    assert_eq!(h.input().await, [Recorded::Scroll(8, 0)]);
}

#[tokio::test]
async fn rejected_wheel_diversion_leaves_zoom_off_and_the_next_press_retries() {
    let h = Harness::new();
    let sim = h.sim(Topology::Direct(DeviceSpec::mx_master_4()));
    let dev = h.device("MX Master 4").await;
    h.command(
        &dev.id,
        json!({"command":"set-binding","control":"gesture",
        "action":{"type":"builtin","id":"wheel-zoom-toggle"}}),
    )
    .await;
    let zoom = || h.shared.registry.snapshot(&dev.id).unwrap().wheel_zoom;
    sim.send(SimCommand::RejectNextWheelMode { slot: DIRECT });
    sim.press(DIRECT, &[GESTURE]);
    sim.release_all(DIRECT);
    h.settle().await;
    assert!(!zoom());
    assert_eq!(sim.snapshot(DIRECT).await.unwrap().hires_mode & 1, 0);
    sim.press(DIRECT, &[GESTURE]);
    h.settle().await;
    assert!(zoom());
    sim.send(SimCommand::Wheel { slot: DIRECT, delta: 15 });
    assert_eq!(h.input().await, [Recorded::Pinch(1.1)]);
}

#[tokio::test]
async fn gesture_toggles_zoom_on_press_and_panel_slows_it_without_ending_the_pinch() {
    let h = Harness::new();
    let sim = h.sim(Topology::Direct(DeviceSpec::mx_master_4()));
    let dev = h.device("MX Master 4").await;
    let bind = |control, action| json!({"command":"set-binding","control":control,"action":action});
    h.command(&dev.id, bind("gesture", json!({"type":"builtin","id":"wheel-zoom-toggle"}))).await;
    h.command(&dev.id, bind("haptic-panel", json!({"type":"wheel-modifier","mode":"precision"}))).await;
    h.command(&dev.id, json!({"command":"set-settings","settings":{"hires_scroll":true,"hires_scroll_units":8}})).await;
    let wheel = |delta| sim.send(SimCommand::Wheel { slot: DIRECT, delta });
    let zoom = || h.shared.registry.snapshot(&dev.id).unwrap().wheel_zoom;

    sim.press(DIRECT, &[GESTURE]);
    wheel(15);
    assert_eq!(h.input().await, [Recorded::Pinch(1.1)]);
    assert!(zoom());
    sim.release_all(DIRECT);
    wheel(15);
    sim.press(DIRECT, &[0x01A0]);
    wheel(-1);
    sim.release_all(DIRECT);
    wheel(15);
    assert_eq!(
        h.input().await,
        [Recorded::Pinch(1.1), Recorded::Pinch(1.1_f64.powf(-1.0 / 60.0)), Recorded::Pinch(1.1)]
    );
    sim.press(DIRECT, &[GESTURE]);
    sim.release_all(DIRECT);
    wheel(1);
    assert_eq!(h.input().await, [Recorded::PinchEnd, Recorded::Scroll(8, 0)]);
    assert!(!zoom());

    // Rebinding the toggle must not leave the wheel stuck in zoom.
    sim.press(DIRECT, &[GESTURE]);
    sim.release_all(DIRECT);
    wheel(15);
    assert_eq!(h.input().await, [Recorded::Pinch(1.1)]);
    h.command(&dev.id, bind("gesture", json!(null))).await;
    wheel(1);
    assert_eq!(h.input().await, [Recorded::PinchEnd, Recorded::Scroll(8, 0)]);
    assert!(!zoom());
    assert!(sim.snapshot(DIRECT).await.unwrap().haptics_played.is_empty());
}

#[tokio::test]
async fn precision_scroll_quarters_only_the_held_main_wheel() {
    let h = Harness::new();
    let sim = h.sim(Topology::Direct(DeviceSpec::mx_master_4()));
    let dev = h.device("MX Master 4").await;
    h.command(
        &dev.id,
        json!({"command":"set-binding","control":"haptic-panel",
        "action":{"type":"wheel-modifier","mode":"precision"}}),
    )
    .await;
    let set = |units| {
        json!({"command":"set-settings","settings":{
            "hires_scroll":"free-spin","hires_scroll_units":units
        }})
    };
    let wheel = |delta| sim.send(SimCommand::Wheel { slot: DIRECT, delta });
    h.command(&dev.id, set(8)).await;
    sim.press(DIRECT, &[0x01A0]);
    h.settle().await;
    wheel(-1);
    assert_eq!(h.input().await, [Recorded::Scroll(-30, 0)]);
    sim.send(SimCommand::Ratchet { slot: DIRECT, engaged: false });
    h.settle().await;
    wheel(1);
    wheel(-15);
    sim.release_all(DIRECT);
    wheel(1);
    assert_eq!(h.input().await, [Recorded::Scroll(2, 0), Recorded::Scroll(-30, 0), Recorded::Scroll(8, 0)]);

    // Keep fractional units across reports, but never across separate holds.
    h.command(&dev.id, set(5)).await;
    sim.press(DIRECT, &[0x01A0]);
    wheel(3);
    sim.release_all(DIRECT);
    sim.press(DIRECT, &[0x01A0]);
    wheel(1);
    wheel(3);
    sim.release_all(DIRECT);
    assert_eq!(h.input().await, [Recorded::Scroll(3, 0), Recorded::Scroll(1, 0), Recorded::Scroll(4, 0)]);
    sim.send(SimCommand::Ratchet { slot: DIRECT, engaged: true });
    h.settle().await;
    assert_eq!(sim.snapshot(DIRECT).await.unwrap().hires_mode, 0);
}

#[tokio::test]
async fn fast_wheel_reversals_preserve_each_signed_report() {
    let h = Harness::new();
    let sim = h.sim(Topology::Direct(DeviceSpec::mx_master_4()));
    let dev = h.device("MX Master 4").await;
    h.command(
        &dev.id,
        json!({"command":"set-settings","settings":{
            "wheel_mode":"free-spin","smartshift":false,"hires_scroll":"free-spin","hires_scroll_units":5
        }}),
    )
    .await;

    // MX Master 4 over Bluetooth. A reversal can arrive as one large report.
    let reversals = [8, 10, 9, 6, 3, -47, 11, 33, 6, 4, 2, 2, -48, -6, -7, -4, -3, -2, -2, -3, 67, 4, 3, 3];
    let mut expected = Vec::new();
    for delta in reversals {
        sim.send(SimCommand::Wheel { slot: DIRECT, delta });
        expected.push(Recorded::Scroll(i32::from(delta) * 5, 0));
    }
    assert_eq!(h.input().await, expected);
}

#[tokio::test]
async fn fine_vertical_scroll_keeps_ratchet_native_and_releases_on_pause() {
    let h = Harness::new();
    let sim = h.sim(Topology::Direct(DeviceSpec::mx_master_4()));
    let dev = h.device("MX Master 4").await;
    let set = |settings| json!({"command":"set-settings","settings":settings});
    let wheel = |delta| sim.send(SimCommand::Wheel { slot: DIRECT, delta });
    let ratchet = |engaged| sim.send(SimCommand::Ratchet { slot: DIRECT, engaged });
    h.command(&dev.id, set(json!({"hires_scroll":"free-spin","hires_scroll_units":5}))).await;
    assert_eq!(sim.snapshot(DIRECT).await.unwrap().hires_mode, 0);
    ratchet(false);
    h.settle().await;
    assert_eq!(sim.snapshot(DIRECT).await.unwrap().hires_mode, 3);
    wheel(1);
    wheel(-15);
    assert_eq!(h.input().await, [Recorded::Scroll(5, 0), Recorded::Scroll(-75, 0)]);
    h.command(
        &dev.id,
        json!({"command":"set-binding","control":"haptic-panel",
        "action":{"type":"wheel-modifier","mode":"precision"}}),
    )
    .await;
    sim.press(DIRECT, &[0x01A0]);
    wheel(1);
    sim.release_all(DIRECT);
    wheel(1);
    assert_eq!(h.input().await, [Recorded::Scroll(1, 0), Recorded::Scroll(5, 0)]);
    ratchet(true);
    h.settle().await;
    assert_eq!(sim.snapshot(DIRECT).await.unwrap().hires_mode, 0);
    ratchet(false);
    h.settle().await;
    h.command(&dev.id, set(json!({"hires_scroll_units":null}))).await;
    assert_eq!(sim.snapshot(DIRECT).await.unwrap().hires_mode, 2);
    h.command(&dev.id, set(json!({"hires_scroll_units":6}))).await;
    wheel(2);
    assert_eq!(h.input().await, [Recorded::Scroll(12, 0)]);
    h.present.send_replace(false);
    h.settle().await;
    assert_eq!(sim.snapshot(DIRECT).await.unwrap().hires_mode, 2);
}

#[tokio::test]
async fn mode_button_reasserts_smartshift_off_when_returning_to_ratchet() {
    let h = Harness::new();
    let sim = h.sim(Topology::Direct(DeviceSpec::mx_master_4()));
    let dev = h.device("MX Master 4").await;
    h.command(
        &dev.id,
        json!({
            "command": "set-binding", "control": "mode-shift",
            "action": { "type": "builtin", "id": "wheel-mode-toggle" }
        }),
    )
    .await;
    for (mode, threshold) in [(1, 10), (2, 255)] {
        if mode == 2 {
            // Simulate a saved preference that differs from the hardware threshold.
            h.shared.config.update_device(&dev.id, |c| c.settings.smartshift = Some(false));
        }
        sim.press(DIRECT, &[0x00C4]);
        sim.release_all(DIRECT);
        h.settle().await;
        let state = sim.snapshot(DIRECT).await.unwrap();
        assert_eq!((state.wheel_mode, state.auto_disengage), (mode, threshold));
        assert_eq!(h.shared.registry.snapshot(&dev.id).unwrap().state.smartshift_threshold, Some(threshold));
    }
}

#[tokio::test]
async fn manual_wheel_resolution_tracks_native_and_bound_toggles() {
    let h = Harness::new();
    let sim = h.sim(Topology::Direct(DeviceSpec::mx_master_4()));
    let dev = h.device("MX Master 4").await;
    let set = |settings| json!({ "command": "set-settings", "settings": settings });
    h.command(
        &dev.id,
        set(json!({
            "smartshift": false, "hires_scroll": "free-spin", "invert_scroll": true
        })),
    )
    .await;
    // Starts ratcheted. Inversion stays set across changes, diversion stays off.
    assert_eq!(sim.snapshot(DIRECT).await.unwrap().hires_mode, 0x04);
    for engaged in [false, true] {
        sim.send(SimCommand::Ratchet { slot: DIRECT, engaged });
        h.eventually(|| {
            let snap = h.shared.registry.snapshot(&dev.id)?;
            (snap.state.hires_scroll == Some(!engaged)).then_some(())
        })
        .await
        .unwrap();
        let state = sim.snapshot(DIRECT).await.unwrap();
        assert_eq!(state.hires_mode, if engaged { 0x04 } else { 0x06 });
        assert_eq!(state.auto_disengage, 255);
    }

    h.command(&dev.id, json!({"command":"run-action","action":{"type":"builtin","id":"wheel-mode-toggle"}})).await;
    let state = sim.snapshot(DIRECT).await.unwrap();
    assert_eq!((state.wheel_mode, state.hires_mode, state.auto_disengage), (1, 0x06, 255));
    h.command(&dev.id, set(json!({"wheel_mode":"ratchet"}))).await;
    assert_eq!(sim.snapshot(DIRECT).await.unwrap().hires_mode, 0x04);

    for fixed in [false, true] {
        h.command(&dev.id, set(json!({"hires_scroll": fixed}))).await;
        sim.send(SimCommand::Ratchet { slot: DIRECT, engaged: fixed });
        h.settle().await;
        assert_eq!(sim.snapshot(DIRECT).await.unwrap().hires_mode, if fixed { 0x06 } else { 0x04 });
    }
}

#[tokio::test]
async fn dpi_cycle_from_a_button() {
    let h = Harness::new();
    let sim = h.sim(Topology::Direct(DeviceSpec::mx_master_3s()));
    let dev = h.device("MX Master 3S").await;
    h.command(
        &dev.id,
        json!({ "command": "set-settings", "settings": { "dpi_presets": [800, 1600, 3200], "dpi": 800 } }),
    )
    .await;
    h.command(&dev.id, json!({ "command": "set-binding", "control": "mode-shift", "action": { "type": "builtin", "id": "dpi-cycle" } })).await;
    for expected in [1600, 3200, 800] {
        sim.press(DIRECT, &[0x00C4]);
        sim.release_all(DIRECT);
        h.settle().await;
        assert_eq!(sim.snapshot(DIRECT).await.unwrap().dpi, expected);
    }
}

#[tokio::test]
async fn precision_mode_while_held() {
    let h = Harness::new();
    let sim = h.sim(Topology::Direct(DeviceSpec::mx_master_3s()));
    let dev = h.device("MX Master 3S").await;
    h.command(
        &dev.id,
        json!({ "command": "set-binding", "control": "forward", "action": { "type": "shift-dpi", "dpi": 400 } }),
    )
    .await;
    sim.press(DIRECT, &[0x0056]);
    h.settle().await;
    assert_eq!(sim.snapshot(DIRECT).await.unwrap().dpi, 400);
    sim.release_all(DIRECT);
    h.settle().await;
    assert_eq!(sim.snapshot(DIRECT).await.unwrap().dpi, 1000);
}

#[tokio::test]
async fn receiver_devices_reconnect() {
    let h = Harness::new();
    let sim = h.sim(Topology::Receiver { kind: ReceiverKind::Bolt, devices: vec![DeviceSpec::mx_master_4()] });
    let dev = h.device("MX Master 4").await;
    assert_eq!(dev.connection.receiver.as_deref(), Some("Bolt Receiver"));
    assert!(dev.capabilities.haptics.is_some());
    assert!(dev.capabilities.smartshift.as_ref().is_some_and(|s| s.torque));
    assert_eq!(sim.snapshot(1).await.unwrap().reporting.get(&GESTURE), Some(&0x11));

    // Asleep: offline, diversions lost. Awake: everything is applied again.
    sim.send(SimCommand::Online { slot: 1, online: false });
    h.eventually(|| h.shared.registry.snapshot(&dev.id).filter(|s| !s.online).map(|_| ())).await.expect("went offline");
    assert!(sim.snapshot(1).await.unwrap().reporting.is_empty());
    sim.send(SimCommand::Online { slot: 1, online: true });
    h.device("MX Master 4").await;
    h.settle().await;
    assert_eq!(sim.snapshot(1).await.unwrap().reporting.get(&GESTURE), Some(&0x11));

    // Haptics.
    h.command(&dev.id, json!({ "command": "play-haptic", "waveform": 4 })).await;
    assert_eq!(sim.snapshot(1).await.unwrap().haptics_played, vec![4]);
}

#[tokio::test]
async fn presses_of_native_controls_are_reported_while_monitoring() {
    let mut h = Harness::new();
    let sim = h.sim(Topology::Direct(DeviceSpec::mx_master_3s()));
    let dev = h.device("MX Master 3S").await;
    h.shared.monitoring.store(true, std::sync::atomic::Ordering::Relaxed);
    h.shared.registry.mailbox(&dev.id).unwrap().send(DeviceMsg::Monitor(true)).unwrap();
    h.settle().await;
    // Back keeps its native function, but its presses are reported.
    let state = sim.snapshot(DIRECT).await.unwrap();
    assert_eq!(state.reporting.get(&BACK), Some(&0x100));
    while h.events.try_recv().is_ok() {}
    sim.press(DIRECT, &[BACK]);
    sim.release_all(DIRECT);
    h.settle().await;
    let mut presses = Vec::new();
    while let Ok(ev) = h.events.try_recv() {
        if let DaemonEvent::Button { control, pressed, .. } = ev {
            presses.push((control, pressed));
        }
    }
    assert_eq!(presses, vec![("back".to_string(), true), ("back".to_string(), false)]);
    assert!(h.input().await.is_empty(), "native controls must not trigger actions");

    // Monitoring off: analytics are turned off again.
    h.shared.registry.mailbox(&dev.id).unwrap().send(DeviceMsg::Monitor(false)).unwrap();
    h.settle().await;
    assert_eq!(sim.snapshot(DIRECT).await.unwrap().reporting.get(&BACK), Some(&0x000));
}

#[tokio::test]
async fn devices_are_released_while_another_user_is_active() {
    let h = Harness::new();
    let sim = h.sim(Topology::Direct(DeviceSpec::mx_master_3s()));
    let dev = h.device("MX Master 3S").await;
    h.command(
        &dev.id,
        json!({ "command": "set-binding", "control": "back", "action": { "type": "keys", "keys": ["KEY_F1"] } }),
    )
    .await;
    assert_eq!(sim.snapshot(DIRECT).await.unwrap().reporting.get(&BACK), Some(&0x01));

    // Another user switches in: everything goes back to native and presses do nothing.
    h.present.send_replace(false);
    h.settle().await;
    let state = sim.snapshot(DIRECT).await.unwrap();
    assert!(state.reporting.values().all(|f| *f == 0), "{:?}", state.reporting);
    sim.press(DIRECT, &[GESTURE]);
    sim.release_all(DIRECT);
    assert!(h.input().await.is_empty());

    // Back at the seat: the configuration is applied again.
    h.present.send_replace(true);
    h.settle().await;
    let state = sim.snapshot(DIRECT).await.unwrap();
    assert_eq!(state.reporting.get(&BACK), Some(&0x01));
    assert_eq!(state.reporting.get(&GESTURE), Some(&0x11));
    sim.press(DIRECT, &[BACK]);
    sim.release_all(DIRECT);
    assert_eq!(h.input().await, tap(&[K::KEY_F1]));
}

#[tokio::test]
async fn unresponsive_device_is_retried() {
    let h = Harness::new();
    let mut spec = DeviceSpec::mx_master_3s();
    spec.start_offline = true;
    let sim = h.sim(Topology::Direct(spec));
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(h.shared.registry.snapshots().is_empty());
    // It starts answering; the next retry picks it up without any notification.
    sim.send(SimCommand::Online { slot: DIRECT, online: true });
    let dev = h.device("MX Master 3S").await;
    assert!(dev.online);
    assert_eq!(sim.snapshot(DIRECT).await.unwrap().reporting.get(&GESTURE), Some(&0x11));
}

#[tokio::test]
async fn stopping_restores_native_behaviour() {
    let h = Harness::new();
    let sim = h.sim(Topology::Direct(DeviceSpec::mx_master_3s()));
    let dev = h.device("MX Master 3S").await;
    h.command(
        &dev.id,
        json!({ "command": "set-binding", "control": "back", "action": { "type": "builtin", "id": "copy" } }),
    )
    .await;
    h.command(&dev.id, json!({ "command": "set-thumbwheel", "binding": { "type": "scroll", "speed": 1.5 } })).await;
    let mailbox = h.shared.registry.mailbox(&dev.id).unwrap();
    let (tx, rx) = tokio::sync::oneshot::channel();
    mailbox.send(DeviceMsg::Stop(tx)).unwrap();
    tokio::time::timeout(Duration::from_secs(2), rx).await.unwrap().unwrap();
    let state = sim.snapshot(DIRECT).await.unwrap();
    assert!(state.reporting.values().all(|f| *f == 0), "{:?}", state.reporting);
    assert!(!state.thumb_diverted);
}

#[tokio::test]
async fn resync_undoes_changes_made_by_other_programs() {
    let h = Harness::new();
    let sim = h.sim(Topology::Direct(DeviceSpec::mx_master_3s()));
    let dev = h.device("MX Master 3S").await;
    h.command(
        &dev.id,
        json!({ "command": "set-binding", "control": "back", "action": { "type": "builtin", "id": "copy" } }),
    )
    .await;
    let diverted = |s: &hidpp::sim::SimSnapshot| s.reporting.get(&0x0053).is_some_and(|f| f & 0x01 != 0);
    assert!(diverted(&sim.snapshot(DIRECT).await.unwrap()));
    sim.send(SimCommand::Reset { slot: DIRECT });
    h.settle().await;
    assert!(!diverted(&sim.snapshot(DIRECT).await.unwrap()));
    h.shared.registry.mailbox(&dev.id).unwrap().send(DeviceMsg::Resync).unwrap();
    h.settle().await;
    assert!(diverted(&sim.snapshot(DIRECT).await.unwrap()));
}

#[tokio::test]
async fn thumbwheel_lights_up_while_monitoring() {
    let mut h = Harness::new();
    let sim = h.sim(Topology::Direct(DeviceSpec::mx_master_3s()));
    let dev = h.device("MX Master 3S").await;
    assert!(!sim.snapshot(DIRECT).await.unwrap().thumb_diverted);
    let mailbox = h.shared.registry.mailbox(&dev.id).unwrap();
    h.shared.monitoring.store(true, std::sync::atomic::Ordering::Relaxed);
    mailbox.send(DeviceMsg::Monitor(true)).unwrap();
    h.settle().await;
    // Diverted so turns can be seen, while still scrolling at native speed.
    assert!(sim.snapshot(DIRECT).await.unwrap().thumb_diverted);
    let lights = |h: &mut Harness| {
        let mut out = Vec::new();
        while let Ok(ev) = h.events.try_recv() {
            if let DaemonEvent::Button { control, pressed, .. } = ev {
                out.push((control, pressed));
            }
        }
        out
    };
    lights(&mut h);
    sim.send(SimCommand::Thumbwheel { slot: DIRECT, rotation: -10, status: 1, flags: 0 });
    sim.send(SimCommand::Thumbwheel { slot: DIRECT, rotation: 0, status: 3, flags: 0 });
    let input = h.input().await;
    let horizontal: i32 = input.iter().map(|r| if let Recorded::Scroll(_, x) = r { *x } else { 0 }).sum();
    assert_eq!(horizontal, 180, "{input:?}");
    let on_off = vec![("thumbwheel".to_string(), true), ("thumbwheel".to_string(), false)];
    assert_eq!(lights(&mut h), on_off);

    // Without a stop report the light goes out by itself.
    sim.send(SimCommand::Thumbwheel { slot: DIRECT, rotation: -10, status: 2, flags: 0 });
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(lights(&mut h), on_off);

    // Not watched any more: the wheel is native again.
    h.shared.monitoring.store(false, std::sync::atomic::Ordering::Relaxed);
    mailbox.send(DeviceMsg::Monitor(false)).unwrap();
    h.settle().await;
    assert!(!sim.snapshot(DIRECT).await.unwrap().thumb_diverted);
}
