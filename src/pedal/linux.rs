//! Linux evdev pedal backend.
//!
//! Device discovery, resolution by vendor:product, the two Python decoder
//! variants (ordinary pedals and the VEC in-USB3 quirk) and a reader thread
//! all live here. The thread owns the grabbed device; the engine only sees
//! the non-blocking [`PedalSource::poll`] seam.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use evdev::{Device, EventType, KeyCode};

use crate::action::ActionDefaults;
use crate::config::{PedalClassic, PedalConfig};

use super::{
    PedalBindings, PedalController, PedalEvent, PedalInput, PedalSetup, PedalSource,
    PedalTransition,
};

/// The reference's sentinel for "no pedal configured".
pub const NO_DEVICE: &str = "/dev/input/eventx";

/// The supported-device list, vendored from the legacy transcription driver distribution so
/// a clean checkout and a release build carry it.
const KNOWN_PEDALS: &str = include_str!("known_hid_footpedals.txt");

/// One device found under `/dev/input`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    pub path: PathBuf,
    pub name: String,
    pub vendor: u16,
    pub product: u16,
    pub version: u16,
}

impl DeviceInfo {
    /// The lower-case `vendor:product` identifier used by the reference.
    pub fn vpid(&self) -> String {
        format!("{:04x}:{:04x}", self.vendor, self.product)
    }
}

/// One row of the shipped known-pedal list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownPedal {
    pub vendor: u16,
    pub product: u16,
    pub name: String,
}

impl KnownPedal {
    pub fn vpid(&self) -> String {
        format!("{:04x}:{:04x}", self.vendor, self.product)
    }
}

/// The pedal settings that influence device selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    /// Explicit override, or the reference's `eventx` sentinel.
    pub device: String,
    /// Pin the explicit path; do not follow `vendor:product`.
    pub lock_device: bool,
    /// `vendor:product` to follow when the event node is renumbered.
    pub vpid_lock: String,
}

impl From<&PedalConfig> for Selection {
    fn from(config: &PedalConfig) -> Self {
        Self {
            device: config.device.clone(),
            lock_device: config.lock_device,
            vpid_lock: config.vpid_lock.clone(),
        }
    }
}

/// The chosen device, or a reason why the session runs without one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolution {
    Device(DeviceInfo),
    NoPedal(String),
}

/// Resolve a pedal using the reference's precedence:
///
/// 1. `lock_device` pins `device` exactly and ignores `vpid_lock`.
/// 2. `vpid_lock` follows the vendor/product pair to whatever event node the
///    kernel assigned.
/// 3. An explicit `device` is used when it exists.
/// 4. Otherwise the first device from the shipped known-pedal list is used.
///
/// A configured path that is absent is never silently replaced; the caller
/// gets a message and the session continues without a pedal.
pub fn resolve(selection: &Selection, devices: &[DeviceInfo]) -> Resolution {
    let explicit = explicit_path(selection);

    if selection.lock_device {
        let Some(path) = explicit else {
            return Resolution::NoPedal(
                "pedal.lock_device is on but pedal.device is not set; continuing without a pedal"
                    .to_string(),
            );
        };
        return match device_for_path(devices, path) {
            Some(device) => Resolution::Device(device),
            None => Resolution::NoPedal(format!(
                "locked foot pedal device {path} does not exist; continuing without a pedal"
            )),
        };
    }

    let vpid = match parse_vpid(&selection.vpid_lock) {
        Ok(vpid) => vpid,
        Err(message) => return Resolution::NoPedal(message),
    };

    if let Some((vendor, product)) = vpid {
        if let Some(device) = devices
            .iter()
            .find(|device| device.vendor == vendor && device.product == product)
        {
            return Resolution::Device(device.clone());
        }
        if explicit.is_none() {
            return Resolution::NoPedal(format!(
                "no foot pedal with vendor:product {:04x}:{product:04x} was found; \
                 continuing without a pedal",
                vendor
            ));
        }
    }

    if let Some(path) = explicit {
        return match device_for_path(devices, path) {
            Some(device) => Resolution::Device(device),
            None => Resolution::NoPedal(format!(
                "foot pedal device {path} does not exist; continuing without a pedal"
            )),
        };
    }

    let known = known_pedals();
    if let Some(device) = devices.iter().find(|device| {
        known
            .iter()
            .any(|known| known.vendor == device.vendor && known.product == device.product)
    }) {
        return Resolution::Device(device.clone());
    }

    Resolution::NoPedal(
        "no foot pedal detected; set pedal.device or pedal.vpid_lock, or connect a known pedal. \
         Continuing without a pedal"
            .to_string(),
    )
}

fn explicit_path(selection: &Selection) -> Option<&str> {
    let path = selection.device.trim();
    if path.is_empty() || path == NO_DEVICE || path.eq_ignore_ascii_case("none") {
        None
    } else {
        Some(path)
    }
}

/// An explicit path that exists but was not in the discovered list (usually
/// because `discover` could not identify it) still gets a chance to open, so
/// the permission error is reported against the real path.
fn device_for_path(devices: &[DeviceInfo], path: &str) -> Option<DeviceInfo> {
    if let Some(device) = devices
        .iter()
        .find(|device| device.path.as_path() == Path::new(path))
    {
        return Some(device.clone());
    }
    Path::new(path).exists().then(|| DeviceInfo {
        path: PathBuf::from(path),
        name: path.to_string(),
        vendor: 0,
        product: 0,
        version: 0,
    })
}

fn parse_vpid(value: &str) -> Result<Option<(u16, u16)>, String> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    let Some((vendor, product)) = value.split_once(':') else {
        return Err(format!(
            "pedal.vpid_lock {value:?} is not vendor:product (for example 05f3:00ff); \
             continuing without a pedal"
        ));
    };
    let parse = |part: &str| u16::from_str_radix(part.trim(), 16);
    match (parse(vendor), parse(product)) {
        (Ok(vendor), Ok(product)) => Ok(Some((vendor, product))),
        _ => Err(format!(
            "pedal.vpid_lock {value:?} is not vendor:product in hexadecimal; \
             continuing without a pedal"
        )),
    }
}

/// The shipped known-pedal list.
///
/// Lines are `vendor:product,Name`; blank lines and `#` comments are ignored.
pub fn known_pedals() -> Vec<KnownPedal> {
    KNOWN_PEDALS
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                return None;
            }
            let (vpid, name) = line.split_once(',')?;
            let (vendor, product) = vpid.split_once(':')?;
            Some(KnownPedal {
                vendor: u16::from_str_radix(vendor.trim(), 16).ok()?,
                product: u16::from_str_radix(product.trim(), 16).ok()?,
                name: name.trim().to_string(),
            })
        })
        .collect()
}

/// Enumerate evdev devices.
///
/// Readable devices are opened through `evdev`; devices the process cannot
/// open are still identified from sysfs, so an unreadable known pedal reaches
/// resolution and produces a permission message instead of looking absent.
pub fn discover() -> Vec<DeviceInfo> {
    let mut found: BTreeMap<PathBuf, DeviceInfo> = BTreeMap::new();

    for (path, device) in evdev::enumerate() {
        found.insert(
            path.clone(),
            DeviceInfo {
                path,
                name: device.name().unwrap_or("unknown input device").to_string(),
                vendor: device.input_id().vendor(),
                product: device.input_id().product(),
                version: device.input_id().version(),
            },
        );
    }

    if let Ok(entries) = fs::read_dir("/dev/input") {
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if !name.starts_with("event") || found.contains_key(&path) {
                continue;
            }
            if let Some(info) = sysfs_info(&path) {
                found.insert(path, info);
            }
        }
    }

    found.into_values().collect()
}

/// Read a device's identity from `/sys/class/input/eventN/device` when it
/// cannot be opened for the ioctl path.
fn sysfs_info(path: &Path) -> Option<DeviceInfo> {
    let name = path.file_name()?.to_string_lossy();
    let base = Path::new("/sys/class/input")
        .join(name.as_ref())
        .join("device");
    let read = |part: &str| fs::read_to_string(base.join(part)).ok();
    let device_name = read("name")?.trim().to_string();
    let vendor = u16::from_str_radix(read("id/vendor")?.trim(), 16).ok()?;
    let product = u16::from_str_radix(read("id/product")?.trim(), 16).ok()?;
    let version = u16::from_str_radix(read("id/version")?.trim(), 16).ok()?;
    Some(DeviceInfo {
        path: path.to_path_buf(),
        name: device_name,
        vendor,
        product,
        version,
    })
}

/// The VEC in-USB3 version quirk: vpid `05f3:00ff` with a version above
/// `0110` reports button values `1/2/4` on one key code.
///
/// A configured `pedal.vpid_lock` wins over the opened device's identity,
/// matching the reference's `footpedal_vpid_lock` gate; when the lock is
/// empty the device itself is used.
pub fn uses_usb3_quirk(
    vendor: u16,
    product: u16,
    device_version: u16,
    configured_vpid: &str,
    configured_version: &str,
) -> bool {
    let (vendor, product) = match parse_vpid(configured_vpid) {
        Ok(Some(vpid)) => vpid,
        Ok(None) => (vendor, product),
        Err(_) => return false,
    };
    if vendor != 0x05f3 || product != 0x00ff {
        return false;
    }
    let configured = configured_version.trim();
    let version = u16::from_str_radix(configured, 16).unwrap_or(device_version);
    version > 0x0110
}

/// A running pedal reader.
pub struct LinuxPedal {
    receiver: Receiver<PedalInput>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl LinuxPedal {
    /// Open, grab and start reading a device.
    ///
    /// Grabbing mirrors the reference and stops the pedal's keystrokes from
    /// leaking into the focused application. A grab failure (another process
    /// already owns the device) is reported as a normal error so the session
    /// can continue without a pedal.
    pub fn open(
        path: &Path,
        classic: PedalClassic,
        configured_vpid: &str,
        configured_version: &str,
    ) -> Result<Self, PedalError> {
        let device = Device::open(path).map_err(|source| PedalError::Open {
            path: path.to_path_buf(),
            source,
        })?;
        let id = device.input_id();
        let usb3 = uses_usb3_quirk(
            id.vendor(),
            id.product(),
            id.version(),
            configured_vpid,
            configured_version,
        );

        let mut device = device;
        device.grab().map_err(|source| PedalError::Grab {
            path: path.to_path_buf(),
            source,
        })?;

        let modifiers = ModifierWatcher::discover(path);
        let (sender, receiver) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let path_for_thread = path.to_path_buf();
        let classic_enabled = classic != PedalClassic::Off;
        let thread = thread::Builder::new()
            .name("stenora-pedal".to_string())
            .spawn(move || {
                read_loop(
                    device,
                    modifiers,
                    classic_enabled,
                    usb3,
                    &path_for_thread,
                    &sender,
                    &thread_stop,
                );
            })
            .map_err(|source| PedalError::Spawn {
                path: path.to_path_buf(),
                source,
            })?;

        Ok(Self {
            receiver,
            stop,
            thread: Some(thread),
        })
    }
}

impl PedalSource for LinuxPedal {
    fn poll(&mut self) -> Vec<PedalInput> {
        let mut inputs = Vec::new();
        while let Ok(input) = self.receiver.try_recv() {
            inputs.push(input);
        }
        inputs
    }
}

impl Drop for LinuxPedal {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// A failure to start the pedal.
#[derive(Debug)]
pub enum PedalError {
    Open { path: PathBuf, source: io::Error },
    Grab { path: PathBuf, source: io::Error },
    Spawn { path: PathBuf, source: io::Error },
}

impl std::fmt::Display for PedalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Open { path, source } => {
                write!(f, "cannot open foot pedal {}: {source}", path.display())?;
                if source.kind() == io::ErrorKind::PermissionDenied {
                    write!(
                        f,
                        "; add your user to the input group or install the udev rule. \
                         Continuing without a pedal"
                    )?;
                } else {
                    write!(f, "; continuing without a pedal")?;
                }
                Ok(())
            }
            Self::Grab { path, source } => write!(
                f,
                "foot pedal {} is already grabbed by another process ({source}); \
                 continuing without a pedal",
                path.display()
            ),
            Self::Spawn { path, source } => write!(
                f,
                "cannot start the foot pedal reader for {}: {source}; \
                 continuing without a pedal",
                path.display()
            ),
        }
    }
}

impl std::error::Error for PedalError {}

/// Resolve and start the Linux pedal.
pub fn start(
    config: &PedalConfig,
    keybinds: &BTreeMap<String, String>,
    defaults: &ActionDefaults,
) -> PedalSetup {
    let (bindings, issues) = PedalBindings::parse(keybinds, defaults);
    let (controller, mut notices) = PedalController::new(
        bindings,
        config.classic,
        [&config.key_1, &config.key_2, &config.key_3, &config.key_4],
    );
    notices.extend(issues.into_iter().map(|issue| issue.to_string()));

    let devices = discover();
    let selection = Selection::from(config);
    let resolution = resolve(&selection, &devices);
    let path = match resolution {
        Resolution::Device(device) => device.path,
        Resolution::NoPedal(message) => {
            notices.push(message);
            return PedalSetup {
                source: None,
                controller,
                notices,
            };
        }
    };

    match LinuxPedal::open(
        &path,
        config.classic,
        &config.vpid_lock,
        &config.vpid_version,
    ) {
        Ok(source) => PedalSetup {
            source: Some(Box::new(source)),
            controller,
            notices,
        },
        Err(error) => {
            notices.push(error.to_string());
            PedalSetup {
                source: None,
                controller,
                notices,
            }
        }
    }
}

struct ModifierWatcher {
    devices: Vec<Device>,
}

impl ModifierWatcher {
    fn discover(exclude: &Path) -> Self {
        let mut devices = Vec::new();
        for (path, device) in evdev::enumerate() {
            if path == exclude {
                continue;
            }
            let Some(keys) = device.supported_keys() else {
                continue;
            };
            let looks_like_keyboard = [
                KeyCode::KEY_LEFTALT,
                KeyCode::KEY_RIGHTALT,
                KeyCode::KEY_LEFTCTRL,
                KeyCode::KEY_RIGHTCTRL,
                KeyCode::KEY_LEFTSHIFT,
                KeyCode::KEY_RIGHTSHIFT,
            ]
            .iter()
            .any(|key| keys.contains(*key));
            if looks_like_keyboard {
                devices.push(device);
            }
        }
        Self { devices }
    }

    fn current(&self) -> super::Modifiers {
        let mut modifiers = super::Modifiers::NONE;
        for device in &self.devices {
            let Ok(keys) = device.get_key_state() else {
                continue;
            };
            modifiers.alt |=
                keys.contains(KeyCode::KEY_LEFTALT) || keys.contains(KeyCode::KEY_RIGHTALT);
            modifiers.ctrl |=
                keys.contains(KeyCode::KEY_LEFTCTRL) || keys.contains(KeyCode::KEY_RIGHTCTRL);
            modifiers.shift |=
                keys.contains(KeyCode::KEY_LEFTSHIFT) || keys.contains(KeyCode::KEY_RIGHTSHIFT);
        }
        modifiers
    }
}

fn read_loop(
    mut device: Device,
    modifiers: ModifierWatcher,
    classic: bool,
    usb3: bool,
    path: &Path,
    sender: &mpsc::Sender<PedalInput>,
    stop: &AtomicBool,
) {
    let mut last_button: Option<String> = None;
    while !stop.load(Ordering::Relaxed) {
        let mut pollfd = libc::pollfd {
            fd: device.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // A timeout lets Drop interrupt a quiet pedal.
        let ready = unsafe { libc::poll(&mut pollfd, 1, 200) };
        if ready < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            let _ = sender.send(PedalInput::Notice(format!(
                "foot pedal {} read failed: {error}; continuing without a pedal",
                path.display()
            )));
            break;
        }
        if ready == 0 {
            continue;
        }
        if pollfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
            let _ = sender.send(PedalInput::Notice(format!(
                "foot pedal {} was disconnected; continuing without a pedal",
                path.display()
            )));
            break;
        }
        if pollfd.revents & libc::POLLIN == 0 {
            continue;
        }

        let events = match device.fetch_events() {
            Ok(events) => events,
            Err(error) => {
                let _ = sender.send(PedalInput::Notice(format!(
                    "foot pedal {} read failed: {error}; continuing without a pedal",
                    path.display()
                )));
                break;
            }
        };

        let modifiers = modifiers.current();
        for event in events {
            if event.event_type() != EventType::KEY {
                continue;
            }
            let decoded = if usb3 {
                decode_usb3(event.value(), classic, &mut last_button)
            } else {
                decode_standard(event.code(), event.value(), classic)
            };
            if let Some((key, transition)) = decoded {
                let _ = sender.send(PedalInput::Event(PedalEvent {
                    key,
                    transition,
                    modifiers,
                }));
            }
        }
    }

    let _ = device.ungrab();
}

/// Decode one ordinary evdev key event.
///
/// The non-classic path keeps only presses; the classic path keeps presses
/// and releases but filters the auto-repeat value.
pub fn decode_standard(code: u16, value: i32, classic: bool) -> Option<(String, PedalTransition)> {
    let transition = match value {
        0 => PedalTransition::Up,
        1 => PedalTransition::Down,
        _ => return None,
    };
    if !classic && transition != PedalTransition::Down {
        return None;
    }

    let name = format!("{:?}", KeyCode::new(code));
    if !(name.starts_with("BTN_") || name.starts_with("KEY_")) {
        return None;
    }
    Some((name, transition))
}

/// Decode one VEC in-USB3 event.
///
/// Button value `1/2/4` maps to `BTN_0/1/2`; value `0` releases the previous
/// button. The non-classic path ignores values other than `1/2/4`, exactly as
/// the Python `PedalThread_in_USB3` does.
pub fn decode_usb3(
    value: i32,
    classic: bool,
    last_button: &mut Option<String>,
) -> Option<(String, PedalTransition)> {
    if !classic && !matches!(value, 1 | 2 | 4) {
        return None;
    }

    let key = match value {
        1 => "BTN_0".to_string(),
        2 => "BTN_1".to_string(),
        4 => "BTN_2".to_string(),
        0 => last_button.clone()?,
        _ => {
            // The reference assigns `None` to the last button for values such
            // as 3, so a following release has nothing to release.
            *last_button = None;
            return None;
        }
    };
    *last_button = Some(key.clone());
    let transition = if value == 0 {
        PedalTransition::Up
    } else {
        PedalTransition::Down
    };
    Some((key, transition))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(path: &str, vendor: u16, product: u16) -> DeviceInfo {
        DeviceInfo {
            path: PathBuf::from(path),
            name: "test pedal".to_string(),
            vendor,
            product,
            version: 0x0111,
        }
    }

    fn selection() -> Selection {
        Selection {
            device: NO_DEVICE.to_string(),
            lock_device: false,
            vpid_lock: String::new(),
        }
    }

    #[test]
    fn known_pedal_list_is_parsed() {
        let known = known_pedals();
        assert!(known.iter().any(|pedal| pedal.vpid() == "05f3:00ff"));
        assert!(known.iter().any(|pedal| pedal.vpid() == "0c45:7403"));
        assert!(known.iter().any(|pedal| pedal.vpid() == "0911:1844"));
        assert!(
            known
                .iter()
                .all(|pedal| pedal.vendor != 0 && pedal.product != 0),
            "{known:?}"
        );
    }

    #[test]
    fn vpid_resolution_follows_a_renumbered_event_node() {
        let selection = Selection {
            vpid_lock: "05f3:00ff".to_string(),
            ..selection()
        };
        let resolution = resolve(&selection, &[device("/dev/input/event9", 0x05f3, 0x00ff)]);
        let Resolution::Device(found) = resolution else {
            panic!("expected the renumbered device, got {resolution:?}");
        };
        assert_eq!(found.path, PathBuf::from("/dev/input/event9"));
    }

    #[test]
    fn a_missing_vpid_reports_a_clear_message() {
        let selection = Selection {
            vpid_lock: "05f3:00ff".to_string(),
            ..selection()
        };
        let resolution = resolve(&selection, &[device("/dev/input/event9", 1, 2)]);
        let Resolution::NoPedal(message) = resolution else {
            panic!("expected no pedal, got {resolution:?}");
        };
        assert!(message.contains("05f3:00ff"), "{message}");
        assert!(message.contains("continuing without a pedal"), "{message}");
    }

    #[test]
    fn an_explicit_device_is_used_when_configured() {
        let selection = Selection {
            device: "/dev/input/event7".to_string(),
            ..selection()
        };
        let resolution = resolve(
            &selection,
            &[
                device("/dev/input/event7", 0x0d50, 0x0040),
                device("/dev/input/event8", 0x0c45, 0x7403),
            ],
        );
        let Resolution::Device(found) = resolution else {
            panic!("expected explicit device, got {resolution:?}");
        };
        assert_eq!(found.path, PathBuf::from("/dev/input/event7"));
    }

    #[test]
    fn lock_device_pins_the_explicit_path_and_ignores_vpid() {
        let selection = Selection {
            device: "/dev/input/event7".to_string(),
            lock_device: true,
            vpid_lock: "0c45:7403".to_string(),
        };
        let resolution = resolve(
            &selection,
            &[
                device("/dev/input/event7", 0x0d50, 0x0040),
                device("/dev/input/event8", 0x0c45, 0x7403),
            ],
        );
        let Resolution::Device(found) = resolution else {
            panic!("expected locked device, got {resolution:?}");
        };
        assert_eq!(found.path, PathBuf::from("/dev/input/event7"));
    }

    #[test]
    fn known_devices_are_detected_without_configuration() {
        let resolution = resolve(
            &selection(),
            &[
                device("/dev/input/event7", 0x046d, 0xc077),
                device("/dev/input/event8", 0x0c45, 0x7403),
            ],
        );
        let Resolution::Device(found) = resolution else {
            panic!("expected known pedal, got {resolution:?}");
        };
        assert_eq!(found.path, PathBuf::from("/dev/input/event8"));
    }

    #[test]
    fn the_eventx_sentinel_means_no_pedal() {
        let resolution = resolve(&selection(), &[]);
        let Resolution::NoPedal(message) = resolution else {
            panic!("expected no pedal, got {resolution:?}");
        };
        assert!(message.contains("no foot pedal detected"), "{message}");
    }

    #[test]
    fn an_invalid_vpid_is_reported() {
        let selection = Selection {
            vpid_lock: "not-a-vpid".to_string(),
            ..selection()
        };
        let Resolution::NoPedal(message) = resolve(&selection, &[]) else {
            panic!("expected no pedal");
        };
        assert!(message.contains("vpid_lock"), "{message}");
    }

    #[test]
    fn vec_usb3_quirk_needs_the_right_vpid_and_a_newer_version() {
        assert!(uses_usb3_quirk(0x05f3, 0x00ff, 0x0111, "", ""));
        assert!(!uses_usb3_quirk(0x05f3, 0x00ff, 0x0110, "", ""));
        assert!(!uses_usb3_quirk(0x0c45, 0x7403, 0x0111, "", ""));
        // The captured configuration version wins when present.
        assert!(uses_usb3_quirk(0x05f3, 0x00ff, 0x0001, "", "0111"));
        assert!(!uses_usb3_quirk(0x05f3, 0x00ff, 0x0111, "", "0100"));
        // A configured lock wins over the opened device's identity.
        assert!(uses_usb3_quirk(0x0c45, 0x7403, 0x0111, "05f3:00ff", "0111"));
        assert!(!uses_usb3_quirk(
            0x05f3,
            0x00ff,
            0x0111,
            "0c45:7403",
            "0111"
        ));
        assert!(!uses_usb3_quirk(
            0x05f3,
            0x00ff,
            0x0111,
            "not-a-vpid",
            "0111"
        ));
    }

    #[test]
    fn ordinary_decode_keeps_only_presses_outside_the_classic_modes() {
        let btn_0 = KeyCode::BTN_0.code();
        assert_eq!(
            decode_standard(btn_0, 1, false),
            Some(("BTN_0".to_string(), PedalTransition::Down))
        );
        assert_eq!(decode_standard(btn_0, 0, false), None);
        assert_eq!(decode_standard(btn_0, 2, false), None);
        assert_eq!(
            decode_standard(btn_0, 0, true),
            Some(("BTN_0".to_string(), PedalTransition::Up))
        );
        assert_eq!(
            decode_standard(btn_0, 1, true),
            Some(("BTN_0".to_string(), PedalTransition::Down))
        );
        assert_eq!(decode_standard(btn_0, 2, true), None);
    }

    #[test]
    fn ordinary_decode_preserves_keyboard_key_names() {
        assert_eq!(
            decode_standard(KeyCode::KEY_F13.code(), 1, false),
            Some(("KEY_F13".to_string(), PedalTransition::Down))
        );
    }

    #[test]
    fn usb3_decode_maps_values_to_the_three_buttons() {
        let mut last = None;
        assert_eq!(
            decode_usb3(1, false, &mut last),
            Some(("BTN_0".to_string(), PedalTransition::Down))
        );
        assert_eq!(
            decode_usb3(2, false, &mut last),
            Some(("BTN_1".to_string(), PedalTransition::Down))
        );
        assert_eq!(
            decode_usb3(4, false, &mut last),
            Some(("BTN_2".to_string(), PedalTransition::Down))
        );
        assert_eq!(decode_usb3(0, false, &mut last), None);
        assert_eq!(
            decode_usb3(0, true, &mut last),
            Some(("BTN_2".to_string(), PedalTransition::Up))
        );
        assert_eq!(decode_usb3(3, true, &mut last), None);
        assert_eq!(decode_usb3(0, true, &mut last), None);
    }

    #[test]
    fn usb3_decode_honours_the_classic_filter() {
        let mut last = None;
        assert_eq!(decode_usb3(0, false, &mut last), None);
        assert_eq!(decode_usb3(3, false, &mut last), None);
        assert_eq!(
            decode_usb3(1, true, &mut last),
            Some(("BTN_0".to_string(), PedalTransition::Down))
        );
    }

    fn pedal_config() -> PedalConfig {
        PedalConfig {
            device: "/dev/input/stenora-does-not-exist".to_string(),
            lock_device: false,
            vpid_lock: String::new(),
            vpid_version: String::new(),
            key_1: "BTN_0".to_string(),
            key_2: "BTN_1".to_string(),
            key_3: "BTN_2".to_string(),
            key_4: "BTN_3".to_string(),
            classic: PedalClassic::Off,
        }
    }

    #[test]
    fn a_missing_device_yields_a_notice_and_no_source() {
        let bindings: BTreeMap<String, String> = [
            ("BTN_0".to_string(), "jump-back".to_string()),
            ("BTN_1".to_string(), "play-pause".to_string()),
        ]
        .into_iter()
        .collect();
        let setup = start(&pedal_config(), &bindings, &ActionDefaults::new(4.0, 20));
        assert!(setup.source.is_none());
        assert!(
            setup
                .notices
                .iter()
                .any(|notice| notice.contains("does not exist")
                    && notice.contains("continuing without a pedal")),
            "{:?}",
            setup.notices
        );
    }
}
