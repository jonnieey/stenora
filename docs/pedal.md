# Foot pedal

Stenora reads the pedal as a Linux `evdev` key device. A reader thread decodes
kernel events, the engine polls it on every tick, and each event resolves to
the same [`Action`](../src/action.rs) the keyboard and command line use. There
is no second playback path.

Linux is the only pedal backend in 1.0.0. Windows and macOS can be added behind
the same `PedalSource` trait without touching the engine.

## Device resolution

The reference udev/hwdb rules are reused by the release packaging (ticket 17).
When installed they normalise every known pedal to `BTN_0`/`BTN_1`/`BTN_2`
and grant the input group access. Stenora itself does not require the rules to
run: the supported-device list is embedded in the binary, so a connected pedal
is detected by vendor/product without editing configuration. A device with
unusual key codes can still be bound directly, for example `KEY_F13 = "play"`.

Resolution order, from highest to lowest precedence:

| Setting | Behaviour |
| --- | --- |
| `pedal.lock_device = true` | Use `pedal.device` exactly. Ignore `vpid_lock`. |
| `pedal.vpid_lock = "vvvv:pppp"` | Find the device with that vendor/product, whatever `/dev/input/eventN` the kernel assigned. |
| `pedal.device = "/dev/input/eventN"` | Use that explicit event node when it exists. |
| neither | Use the first connected device from the known-pedal list. |

`/dev/input/eventx` (the reference sentinel), an empty value, or `none` means
"no explicit device". `pedal.vpid_version` records the version captured next
to a lock; it selects the VEC in-USB3 decoder and defaults to the version the
device itself reports.

The reader always grabs the device, as the reference does, so pedal presses do
not leak into LibreOffice. A grab failure means another process owns the
pedal; the session continues without one.

### Reassignment

A renumbered event node needs no configuration change when either:

- `pedal.vpid_lock` names the vendor/product, or
- the pedal is in the shipped known-device list and is auto-detected.

An explicit `pedal.device` path is intentional; if it disappears, Stenora says
so and continues rather than silently choosing a different device. Set
`vpid_lock` (and leave `lock_device = false`) to follow a device that moves.

## Bindings

`keybind.toml` `[pedal]` maps an evdev key name to any action in the shared
vocabulary:

```toml
[pedal]
BTN_0 = "jump-back"
BTN_1 = "play-pause"
BTN_2 = "jump-forward"
# Optional fourth pedal:
BTN_3 = "mute"

# Alt/Ctrl/Shift alternates:
"alt+BTN_0" = "stop"
"ctrl+BTN_0" = "volume +5"
"shift+BTN_0" = "volume -5"
"ctrl+shift+BTN_0" = "play"
```

A single modifier with no entry is **deactivated**, matching the reference's
`ALT_PEDAL_1 = 9`: it does not fall back to the base action. Two or more
modifiers pressed together fall back to the base action, matching the
reference's override-mask behaviour. Modifier state is read from readable
keyboard devices with `EVIOCGKEY` at the moment of the pedal event; if no
keyboard is readable, pedals still work with no modifier.

Invalid entries are reported once and skipped; they never take the session
down. An empty action (`BTN_3 = ""`) explicitly deactivates a pedal.

The three primary pedal codes are `pedal.key_1`–`key_3` (default
`BTN_0`/`BTN_1`/`BTN_2`). The optional fourth is `pedal.key_4` (default
`BTN_3`).

## Classic hold modes

`pedal.classic` selects the reference's `CLASSIC` behaviour for the pedal whose
base action is `play-pause` (the first of `key_1`–`key_3`). Other pedals keep
ordinary press-to-act behaviour.

| `pedal.classic` | Press | Release |
| --- | --- | --- |
| `"off"` (default) | Toggle play/pause | Ignored |
| `"hold-to-play"` | Play if paused; ignored if playing | Pause |
| `"hold-to-pause"` | Pause if playing; ignored if paused | Play |

This is the reference's play/pause pedal special case: the play/pause binding
is checked before the ordinary action table, and its release edge is handled
even though every other pedal ignores releases. Auto-repeat (`Held`) is
filtered. If no primary pedal is bound to `play-pause`, the classic modes are
disabled with a notice rather than appearing broken.

## Failures

A missing, unreadable, grabbed or disconnected device produces one clear
message and the session continues without a pedal. Typical messages:

- `pedal.lock_device is on but pedal.device is not set; continuing without a pedal`
- `cannot open foot pedal /dev/input/event5: Permission denied; add your user to the input group or install the udev rule. Continuing without a pedal`
- `no foot pedal with vendor:product 05f3:00ff was found; continuing without a pedal`
- `foot pedal /dev/input/event5 was disconnected; continuing without a pedal`
- `foot pedal key BTN_9 has no binding; add it to [pedal] in keybind.toml`

In `play` these go to stderr (startup) or the status stream (runtime); in
`serve` runtime notices appear as `{"event":"notice","message":"…"}`. They are
never fatal and never stop playback.

## VEC in-USB3 quirk

The VEC pedal with vendor:product `05f3:00ff` and a version above `0110`
reports button values `1/2/4` on one key code instead of three key codes.
Stenora ports the reference's `PedalThread_in_USB3` mapping: `1 → BTN_0`,
`2 → BTN_1`, `4 → BTN_2`, and value `0` releases the previous button.

## Verification

`tests/pedal_device.rs` creates real `uinput` devices and exercises the reader,
device resolution, modifier lookup and engine dispatch against them, including
the VEC quirk and a renumbered event node. The tests skip cleanly where
`/dev/uinput` is unavailable. The library's scripted-source tests cover the
same policy without hardware.

No physical pedal is attached to the development machine used for this
ticket; the hardware steps that need a real pedal are listed in the ticket's
comments.

> **Next:** [LibreOffice integration](libreoffice-integration.md) — what the session lets Writer do — then [Extension and monitoring](extension-and-monitoring.md), and the full byte-level contract in [protocol.md](protocol.md).
