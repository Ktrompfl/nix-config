use crate::{Event, Gesture, GestureKind, InputEvent, KeymapNames, Leds, Result, Scroll, ScrollAxis, Touch};
use input::{
    DeviceCapability, Libinput, LibinputInterface, SendEventsMode,
    event::{
        DeviceEvent, EventTrait, GestureEvent, KeyboardEvent, PointerEvent, SwitchEvent, TouchEvent,
        gesture::{
            GestureEndEvent, GestureEventCoordinates, GestureEventTrait, GestureHoldEvent, GesturePinchEvent,
            GesturePinchEventTrait, GestureSwipeEvent,
        },
        keyboard::{KeyState, KeyboardEventTrait},
        pointer::{Axis, ButtonState, PointerEventTrait, PointerScrollEvent},
        switch::{Switch, SwitchState},
        touch::{TouchEventPosition, TouchEventSlot},
    },
};
use serde::Deserialize;
use std::{
    os::fd::{AsFd, BorrowedFd},
    rc::Rc,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceKind {
    Keyboard,
    Pointer,
    Touchpad,
    Touchscreen,
    Other,
}

impl DeviceKind {
    pub fn name(self) -> &'static str {
        match self {
            DeviceKind::Keyboard => "keyboard",
            DeviceKind::Pointer => "pointer",
            DeviceKind::Touchpad => "touchpad",
            DeviceKind::Touchscreen => "touchscreen",
            DeviceKind::Other => "other",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct InputDevice<'a> {
    pub name: &'a str,
    pub kind: DeviceKind,
    pub vendor: u32,
    pub product: u32,
}

macro_rules! choices {
    ($($name:ident { $($choice:ident),* })*) => {$(
        #[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
        #[serde(rename_all = "kebab-case")]
        pub enum $name {
            $($choice,)*
        }

        impl From<$name> for input::$name {
            fn from(choice: $name) -> Self {
                match choice {
                    $($name::$choice => Self::$choice,)*
                }
            }
        }
    )*};
}

choices! {
    AccelProfile { Flat, Adaptive }
    ScrollMethod { NoScroll, TwoFinger, Edge, OnButtonDown }
    ClickMethod { ButtonAreas, Clickfinger }
}

crate::settings! {
    pub struct InputConfig {
        pub enabled: bool,
        pub tap: bool,
        pub tap_drag: bool,
        pub drag_lock: bool,
        pub natural_scroll: bool,
        pub left_handed: bool,
        pub middle_emulation: bool,
        pub disable_while_typing: bool,
        pub accel_profile: AccelProfile,
        pub accel_speed: f64,
        pub scroll_method: ScrollMethod,
        pub scroll_button: u32,
        pub click_method: ClickMethod,
        pub scroll_factor: f64,
        pub keymap: KeymapNames,
        pub output: String,
    }
}

pub type Config = Rc<dyn Fn(&InputDevice) -> InputConfig>;

pub struct Inputs {
    config: Config,
    libinput: Libinput,
    devices: Vec<(input::Device, Option<KeymapNames>)>,
    active_keymap: Option<KeymapNames>,
    leds: Leds,
}

impl AsFd for Inputs {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.libinput.as_fd()
    }
}

impl Inputs {
    pub fn open(interface: impl LibinputInterface + 'static, config: Config) -> Result<Self> {
        let mut libinput = Libinput::new_with_udev(interface);
        libinput.udev_assign_seat("seat0").map_err(|()| "cannot assign libinput seat")?;
        Ok(Self { config, libinput, devices: vec![], active_keymap: None, leds: Leds::default() })
    }

    pub fn activate(&mut self, active: bool) {
        match active {
            true => drop(self.libinput.resume()),
            false => self.libinput.suspend(),
        }
    }

    pub fn configure(&mut self, config: Config) {
        self.devices.iter_mut().for_each(|(device, keymap)| *keymap = configure_device(device, &config));
        (self.config, self.active_keymap) = (config, None);
    }

    pub fn list(&self) -> Vec<(DeviceKind, String)> {
        self.devices.iter().map(|(d, _)| describe(d)).map(|d| (d.kind, d.name.to_string())).collect()
    }

    pub fn set_leds(&mut self, leds: Leds) {
        self.leds = leds;
        self.devices.iter_mut().for_each(|(d, _)| d.led_update(led(leds)));
    }

    pub fn dispatch(&mut self, events: &mut Vec<Event>) -> Result<()> {
        self.libinput.dispatch()?;
        let mut push = |event| events.push(Event::Input(event));
        let mut lid = None;
        for event in self.libinput.by_ref() {
            match event {
                input::Event::Device(DeviceEvent::Added(added)) => {
                    let mut device = added.device();
                    if device.switch_has_switch(Switch::Lid) == Ok(true) {
                        lid = Some(false);
                    }
                    let keymap = configure_device(&mut device, &self.config);
                    device.led_update(led(self.leds));
                    self.devices.push((device, keymap));
                    push(touchscreen(&self.devices));
                }
                input::Event::Device(DeviceEvent::Removed(removed)) => {
                    let device = removed.device();
                    self.devices.retain(|(d, _)| *d != device);
                    push(touchscreen(&self.devices));
                }
                input::Event::Keyboard(KeyboardEvent::Key(key)) => {
                    let pressed = key.key_state() == KeyState::Pressed;
                    if key.seat_key_count() == u32::from(pressed) {
                        let device = key.device();
                        let keymap = self.devices.iter().find(|(d, _)| *d == device).and_then(|(_, m)| m.clone());
                        if pressed && keymap != self.active_keymap {
                            self.active_keymap = keymap.clone();
                            push(InputEvent::ActiveKeymap(keymap));
                        }
                        push(InputEvent::Key { key: key.key(), pressed })
                    }
                }
                input::Event::Pointer(PointerEvent::Motion(m)) => {
                    let delta = [m.dx(), m.dy(), m.dx_unaccelerated(), m.dy_unaccelerated()];
                    push(InputEvent::RelativeMotion { delta, usec: m.time_usec() });
                }
                input::Event::Pointer(PointerEvent::MotionAbsolute(m)) => {
                    push(InputEvent::AbsoluteMotion { x: m.absolute_x_transformed(1), y: m.absolute_y_transformed(1) })
                }
                input::Event::Pointer(PointerEvent::Button(b)) => {
                    let pressed = b.button_state() == ButtonState::Pressed;
                    if b.seat_button_count() == u32::from(pressed) {
                        push(InputEvent::Button { button: b.button(), pressed })
                    }
                }
                input::Event::Pointer(PointerEvent::ScrollWheel(s)) => {
                    push(scroll(&s, &self.config, Scroll::WHEEL, |axis| s.scroll_value_v120(axis)))
                }
                input::Event::Pointer(PointerEvent::ScrollFinger(s)) => {
                    push(scroll(&s, &self.config, Scroll::FINGER, |_| 0.0))
                }
                input::Event::Pointer(PointerEvent::ScrollContinuous(s)) => {
                    push(scroll(&s, &self.config, Scroll::CONTINUOUS, |_| 0.0))
                }
                input::Event::Touch(t) => touch(t, &self.config).into_iter().for_each(|t| push(InputEvent::Touch(t))),
                input::Event::Switch(SwitchEvent::Toggle(t)) if t.switch() == Some(Switch::Lid) => {
                    lid = Some(t.switch_state() == SwitchState::On)
                }
                input::Event::Gesture(g) => gesture(g).into_iter().for_each(|g| push(InputEvent::Gesture(g))),
                _ => {}
            }
        }
        lid.into_iter().for_each(|closed| push(InputEvent::Lid { closed }));
        Ok(())
    }
}

fn led(leds: Leds) -> input::Led {
    let mut led = input::Led::empty();
    led.set(input::Led::NUMLOCK, leds.num);
    led.set(input::Led::CAPSLOCK, leds.caps);
    led.set(input::Led::SCROLLLOCK, leds.scroll);
    led
}

fn gesture(event: GestureEvent) -> Option<Gesture> {
    let fingers = |e: &dyn GestureEventTrait| e.finger_count().max(0) as u32;
    let (swipe, pinch, hold) = (GestureKind::Swipe, GestureKind::Pinch, GestureKind::Hold);
    Some(match event {
        GestureEvent::Swipe(GestureSwipeEvent::Begin(e)) => Gesture::Begin(swipe, fingers(&e)),
        GestureEvent::Swipe(GestureSwipeEvent::Update(e)) => {
            Gesture::Update { dx: e.dx(), dy: e.dy(), scale: 1.0, rotation: 0.0 }
        }
        GestureEvent::Swipe(GestureSwipeEvent::End(e)) => Gesture::End(e.cancelled()),
        GestureEvent::Pinch(GesturePinchEvent::Begin(e)) => Gesture::Begin(pinch, fingers(&e)),
        GestureEvent::Pinch(GesturePinchEvent::Update(e)) => {
            Gesture::Update { dx: e.dx(), dy: e.dy(), scale: e.scale(), rotation: e.angle_delta() }
        }
        GestureEvent::Pinch(GesturePinchEvent::End(e)) => Gesture::End(e.cancelled()),
        GestureEvent::Hold(GestureHoldEvent::Begin(e)) => Gesture::Begin(hold, fingers(&e)),
        GestureEvent::Hold(GestureHoldEvent::End(e)) => Gesture::End(e.cancelled()),
        _ => return None,
    })
}

fn touchscreen(devices: &[(input::Device, Option<KeymapNames>)]) -> InputEvent {
    InputEvent::Touchscreen(devices.iter().any(|(d, _)| describe(d).kind == DeviceKind::Touchscreen))
}

fn touch(event: TouchEvent, config: &Config) -> Option<Touch> {
    Some(match event {
        TouchEvent::Down(e) => {
            let device = e.device();
            let output = config(&describe(&device)).output.or_else(|| device.output_name().map(String::from));
            Touch::Down { slot: e.seat_slot(), x: e.x_transformed(1), y: e.y_transformed(1), output }
        }
        TouchEvent::Motion(e) => Touch::Motion { slot: e.seat_slot(), x: e.x_transformed(1), y: e.y_transformed(1) },
        TouchEvent::Up(e) => Touch::Up { slot: e.seat_slot() },
        TouchEvent::Frame(_) => Touch::Frame,
        TouchEvent::Cancel(_) => Touch::Cancel,
        _ => return None,
    })
}

fn describe(device: &input::Device) -> InputDevice<'_> {
    let has = |cap| device.has_capability(cap);
    let kind = match () {
        _ if has(DeviceCapability::Pointer) && device.config_tap_finger_count() > 0 => DeviceKind::Touchpad,
        _ if has(DeviceCapability::Touch) => DeviceKind::Touchscreen,
        _ if has(DeviceCapability::Pointer) => DeviceKind::Pointer,
        _ if has(DeviceCapability::Keyboard) => DeviceKind::Keyboard,
        _ => DeviceKind::Other,
    };
    InputDevice { name: device.name(), kind, vendor: device.id_vendor(), product: device.id_product() }
}

fn scroll<E: PointerScrollEvent + EventTrait>(
    event: &E,
    config: &Config,
    source: u32,
    value120: impl Fn(Axis) -> f64,
) -> InputEvent {
    let device = event.device();
    let factor = config(&describe(&device)).scroll_factor.unwrap_or(1.0);
    let inverted = device.config_scroll_natural_scroll_enabled();
    let axis = |axis| {
        event.has_axis(axis).then(|| ScrollAxis {
            value: event.scroll_value(axis) * factor,
            value120: (value120(axis) * factor).round() as i32,
            inverted,
        })
    };
    InputEvent::Scroll(Scroll { source, axes: [axis(Axis::Vertical), axis(Axis::Horizontal)] })
}

fn configure_device(device: &mut input::Device, config: &Config) -> Option<KeymapNames> {
    let c = config(&describe(device));
    log::info!("input device {:?}: {c:?}", describe(device));
    let mode = if c.enabled == Some(false) { SendEventsMode::DISABLED } else { SendEventsMode::ENABLED };
    let _ = device.config_send_events_set_mode(mode);
    macro_rules! apply {
        ($($option:ident: $set:ident or $default:ident,)*) => {
            $(let _ = device.$set(c.$option.unwrap_or(device.$default()));)*
        };
    }
    apply! {
        tap: config_tap_set_enabled or config_tap_default_enabled,
        tap_drag: config_tap_set_drag_enabled or config_tap_default_drag_enabled,
        drag_lock: config_tap_set_drag_lock_enabled or config_tap_default_drag_lock_enabled,
        natural_scroll: config_scroll_set_natural_scroll_enabled or config_scroll_default_natural_scroll_enabled,
        left_handed: config_left_handed_set or config_left_handed_default,
        middle_emulation: config_middle_emulation_set_enabled or config_middle_emulation_default_enabled,
        disable_while_typing: config_dwt_set_enabled or config_dwt_default_enabled,
        scroll_button: config_scroll_set_button or config_scroll_default_button,
        accel_speed: config_accel_set_speed or config_accel_default_speed,
    }
    macro_rules! choose {
        ($($option:ident: $set:ident or $default:ident,)*) => {
            $(if let Some(choice) = c.$option.map(Into::into).or(device.$default()) {
                let _ = device.$set(choice);
            })*
        };
    }
    choose! {
        accel_profile: config_accel_set_profile or config_accel_default_profile,
        scroll_method: config_scroll_set_method or config_scroll_default_method,
        click_method: config_click_set_method or config_click_default_method,
    }
    c.keymap
}
