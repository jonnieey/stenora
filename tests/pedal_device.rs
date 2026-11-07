//! Integration tests against simulated evdev pedals.
//!
//! These use `uinput`, so they exercise the real Linux reader, the device
//! resolution and the engine dispatcher together. On a machine where
//! `/dev/uinput` is unavailable the tests report a skip and return; the
//! scripted-source tests in the library cover the same policy without
//! hardware.

#![cfg(target_os = "linux")]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::thread::sleep;
use std::time::{Duration, Instant};

use evdev::uinput::VirtualDevice;
use evdev::{AttributeSet, BusType, InputId, KeyCode, KeyEvent};
use stenora::action::ActionDefaults;
use stenora::config::PedalClassic;
use stenora::engine::{Command, Engine, Event, PlaybackState};
use stenora::pedal::linux::{discover, resolve, DeviceInfo, LinuxPedal, Selection, NO_DEVICE};
use stenora::pedal::{Modifiers, PedalBindings, PedalController};
use stenora::player::FakePlayer;

/// uinput and the global `/dev/input` namespace are process-wide resources.
/// Serialise the simulated devices so auto-detection, udev setup and the
/// shared keyboard modifier state cannot influence another test.
static UINPUT: Mutex<()> = Mutex::new(());

fn uinput_guard() -> MutexGuard<'static, ()> {
    UINPUT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn virtual_pedal(
    name: &str,
    vendor: u16,
    product: u16,
    version: u16,
    keys: &[KeyCode],
) -> Option<(VirtualDevice, PathBuf)> {
    let set: AttributeSet<KeyCode> = keys.iter().copied().collect();
    let mut device = match VirtualDevice::builder() {
        Ok(builder) => builder
            .name(name)
            .input_id(InputId::new(BusType::BUS_USB, vendor, product, version))
            .with_keys(&set)
            .and_then(|builder| builder.build()),
        Err(error) => {
            eprintln!("skipping: cannot open /dev/uinput: {error}");
            return None;
        }
    }
    .map_err(|error| {
        eprintln!("skipping: cannot create a virtual input device: {error}");
        error
    })
    .ok()?;

    let path = device.enumerate_dev_nodes_blocking().ok()?.next()?.ok()?;
    if !wait_until_readable(&path) {
        eprintln!(
            "skipping: {} never became readable (uinput device permissions)",
            path.display()
        );
        return None;
    }
    Some((device, path))
}

/// Uinput creates the event node before udev has applied the `input` group
/// permissions. Wait for the node to become openable so the test exercises
/// the reader rather than racing device setup.
fn wait_until_readable(path: &std::path::Path) -> bool {
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if evdev::Device::open(path).is_ok() {
            return true;
        }
        sleep(Duration::from_millis(25));
    }
    false
}

fn emit(device: &mut VirtualDevice, key: KeyCode, value: i32) {
    device
        .emit(&[KeyEvent::new(key, value).into()])
        .expect("emit");
}

fn controller(entries: &[(&str, &str)], classic: PedalClassic) -> PedalController {
    let map: BTreeMap<String, String> = entries
        .iter()
        .map(|(key, action)| (key.to_string(), action.to_string()))
        .collect();
    let (bindings, issues) = PedalBindings::parse(&map, &ActionDefaults::new(4.0, 20));
    assert!(issues.is_empty(), "{issues:?}");
    let (controller, notices) =
        PedalController::new(bindings, classic, ["BTN_0", "BTN_1", "BTN_2", "BTN_3"]);
    assert!(notices.is_empty(), "{notices:?}");
    controller
}

fn engine() -> Engine<FakePlayer> {
    let mut engine = Engine::new(FakePlayer::new(), 100);
    engine
        .handle(Command::Open(PathBuf::from("/media/tone.flac")))
        .expect("open");
    engine
}

fn wait_for_state(engine: &mut Engine<FakePlayer>, expected: PlaybackState) -> bool {
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        let events = engine.handle(Command::Poll).expect("poll");
        if events
            .iter()
            .any(|event| matches!(event, Event::State { state } if *state == expected))
        {
            return true;
        }
        sleep(Duration::from_millis(20));
    }
    false
}

#[test]
fn a_simulated_pedal_press_drives_the_engine() {
    let _guard = uinput_guard();
    let Some((mut device, path)) = virtual_pedal(
        "stenora-test-pedal",
        0xdead,
        0xb001,
        0x0111,
        &[KeyCode::BTN_0, KeyCode::BTN_1, KeyCode::BTN_2],
    ) else {
        return;
    };

    let source = LinuxPedal::open(&path, PedalClassic::Off, "", "").expect("open simulated pedal");
    let mut engine = engine();
    engine.attach_pedal(
        Box::new(source),
        controller(&[("BTN_1", "play-pause")], PedalClassic::Off),
    );

    emit(&mut device, KeyCode::BTN_1, 1);
    assert!(
        wait_for_state(&mut engine, PlaybackState::Paused),
        "a press on BTN_1 should pause playback"
    );

    emit(&mut device, KeyCode::BTN_1, 0);
    // Outside the classic modes a release must not toggle again.
    sleep(Duration::from_millis(150));
    let events = engine.handle(Command::Poll).expect("poll");
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, Event::State { .. })),
        "release should be ignored: {events:?}"
    );
}

#[test]
fn a_simulated_keyboard_modifier_selects_the_alternate_pedal_action() {
    let _guard = uinput_guard();
    let Some((mut keyboard, _keyboard_path)) = virtual_pedal(
        "stenora-test-keyboard",
        0xdead,
        0xb002,
        0x0111,
        &[KeyCode::KEY_LEFTCTRL, KeyCode::KEY_A],
    ) else {
        return;
    };
    let Some((mut pedal, pedal_path)) = virtual_pedal(
        "stenora-test-modifier-pedal",
        0xdead,
        0xb003,
        0x0111,
        &[KeyCode::BTN_0],
    ) else {
        return;
    };

    let source =
        LinuxPedal::open(&pedal_path, PedalClassic::Off, "", "").expect("open simulated pedal");
    let mut engine = engine();
    engine.attach_pedal(
        Box::new(source),
        controller(
            &[("BTN_0", "jump-back"), ("ctrl+BTN_0", "stop")],
            PedalClassic::Off,
        ),
    );

    emit(&mut keyboard, KeyCode::KEY_LEFTCTRL, 1);
    sleep(Duration::from_millis(100));
    emit(&mut pedal, KeyCode::BTN_0, 1);

    assert!(
        wait_for_state(&mut engine, PlaybackState::Stopped),
        "Ctrl + BTN_0 should select the configured stop action"
    );

    emit(&mut keyboard, KeyCode::KEY_LEFTCTRL, 0);
}

#[test]
fn the_vec_usb3_quirk_is_decoded_from_a_real_device_node() {
    let _guard = uinput_guard();
    let Some((mut device, path)) = virtual_pedal(
        "stenora-test-vec",
        0x05f3,
        0x00ff,
        0x0111,
        &[KeyCode::BTN_LEFT],
    ) else {
        return;
    };

    let source = LinuxPedal::open(&path, PedalClassic::Off, "05f3:00ff", "0111")
        .expect("open simulated VEC");
    let mut engine = engine();
    engine.attach_pedal(
        Box::new(source),
        controller(&[("BTN_1", "play-pause")], PedalClassic::Off),
    );

    // Value 2 maps to BTN_1 for this hardware version.
    emit(&mut device, KeyCode::BTN_LEFT, 2);
    assert!(
        wait_for_state(&mut engine, PlaybackState::Paused),
        "VEC value 2 should decode as BTN_1 and pause"
    );
}

#[test]
fn a_renumbered_event_node_is_found_by_vendor_and_product() {
    let _guard = uinput_guard();
    let Some((_device, path)) = virtual_pedal(
        "stenora-test-renumber",
        0xdead,
        0xb004,
        0x0111,
        &[KeyCode::BTN_0],
    ) else {
        return;
    };

    let selection = Selection {
        device: NO_DEVICE.to_string(),
        lock_device: false,
        vpid_lock: "dead:b004".to_string(),
    };
    let devices = discover();
    let resolution = resolve(&selection, &devices);
    let stenora::pedal::linux::Resolution::Device(found) = resolution else {
        panic!("expected the simulated pedal, got {resolution:?}");
    };
    assert_eq!(found.path, path);
    assert_eq!(found.vpid(), "dead:b004");
}

#[test]
fn a_locked_device_keeps_the_explicit_path() {
    let _guard = uinput_guard();
    let Some((_device, path)) = virtual_pedal(
        "stenora-test-locked",
        0xdead,
        0xb005,
        0x0111,
        &[KeyCode::BTN_0],
    ) else {
        return;
    };

    let devices: Vec<DeviceInfo> = discover();
    let selection = Selection {
        device: path.display().to_string(),
        lock_device: true,
        vpid_lock: "dead:b004".to_string(),
    };
    let stenora::pedal::linux::Resolution::Device(found) = resolve(&selection, &devices) else {
        panic!("expected the locked device");
    };
    assert_eq!(found.path, path);
}

#[test]
fn an_unreadable_explicit_device_produces_a_message_without_a_panic() {
    let _guard = uinput_guard();
    let error = match LinuxPedal::open(
        std::path::Path::new("/dev/input/does-not-exist"),
        PedalClassic::Off,
        "",
        "",
    ) {
        Ok(_) => panic!("missing device should fail"),
        Err(error) => error,
    };
    let message = error.to_string();
    assert!(message.contains("continuing without a pedal"), "{message}");
}

#[test]
fn pedal_to_action_latency_stays_inside_the_budget() {
    let _guard = uinput_guard();
    let Some((mut device, path)) = virtual_pedal(
        "stenora-test-latency",
        0xdead,
        0xb006,
        0x0111,
        &[KeyCode::BTN_1],
    ) else {
        return;
    };

    let source = LinuxPedal::open(&path, PedalClassic::Off, "", "").expect("open simulated pedal");
    let mut engine = engine();
    engine.attach_pedal(
        Box::new(source),
        controller(&[("BTN_1", "play-pause")], PedalClassic::Off),
    );

    // Simulate the session's 20 ms poll interval so the measurement includes
    // the part that waits for the engine tick.
    let mut samples = Vec::new();
    for _ in 0..10 {
        let start = Instant::now();
        emit(&mut device, KeyCode::BTN_1, 1);
        let deadline = start + Duration::from_secs(3);
        loop {
            let events = engine.handle(Command::Poll).expect("poll");
            if events
                .iter()
                .any(|event| matches!(event, Event::State { .. }))
            {
                samples.push(start.elapsed());
                break;
            }
            assert!(Instant::now() < deadline, "pedal action timed out");
            sleep(Duration::from_millis(20));
        }
        // A release is ignored outside the classic modes.
        emit(&mut device, KeyCode::BTN_1, 0);
        sleep(Duration::from_millis(20));
        engine.handle(Command::Poll).expect("drain release");
    }

    samples.sort();
    let p95 = samples[samples.len() * 95 / 100];
    eprintln!(
        "pedal-to-action: p95 {:.2} ms, max {:.2} ms",
        p95.as_secs_f64() * 1000.0,
        samples.last().expect("samples").as_secs_f64() * 1000.0
    );
    assert!(
        p95 <= Duration::from_millis(50),
        "pedal-to-action p95 {p95:?} exceeds the 50 ms budget"
    );
}

#[test]
fn a_modifier_binding_is_inert_when_no_keyboard_is_readable() {
    let _guard = uinput_guard();
    // Purely a policy assertion: with no modifier held the base action wins.
    let controller = controller(
        &[("BTN_0", "jump-back"), ("ctrl+BTN_0", "stop")],
        PedalClassic::Off,
    );
    let event = stenora::pedal::PedalEvent {
        key: "BTN_0".to_string(),
        transition: stenora::pedal::PedalTransition::Down,
        modifiers: Modifiers::NONE,
    };
    assert_eq!(
        controller.action_for(&event, true, false),
        stenora::pedal::PedalAction::Action(stenora::action::Action::Jump {
            by: stenora::time::Secs::new(-4.0)
        })
    );
}
