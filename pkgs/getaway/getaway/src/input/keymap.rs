use kbvm::{
    Components, GroupIndex, Keycode, ModifierMask,
    lookup::LookupTable,
    state_machine::{Direction, State, StateMachine},
    xkb::{
        self, Context,
        diagnostic::{Diagnostic, DiagnosticHandler, DiagnosticKind, WriteToLog},
        keymap::IndicatorMatcher,
        rmlvo::Group,
    },
};
use kms::{KeymapNames, Leds};
use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, memfd_create};
use std::{fs::File, io, iter, os::fd::OwnedFd, os::unix::fs::FileExt, rc::Rc};
use wm::Keysym;

pub struct Keymap {
    pub names: KeymapNames,
    pub fd: OwnedFd,
    pub size: u32,
    table: LookupTable,
    machine: StateMachine,
    indicators: Vec<(String, IndicatorMatcher)>,
}

impl Keymap {
    pub fn new(names: &KeymapNames) -> io::Result<Self> {
        let keymap = from_names(names, WriteToLog);
        let text = [keymap.format().to_string().as_bytes(), &[0]].concat();
        let fd = memfd_create("getaway-keymap", MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING)?;
        File::from(fd.try_clone()?).write_all_at(&text, 0)?;
        fcntl_add_seals(&fd, SealFlags::WRITE | SealFlags::SHRINK | SealFlags::GROW)?;
        let builder = keymap.to_builder();
        Ok(Self {
            names: names.clone(),
            fd,
            size: text.len() as u32,
            table: builder.build_lookup_table(),
            machine: builder.build_state_machine(),
            indicators: keymap.indicators().map(|i| (i.name().to_string(), i.matcher())).collect(),
        })
    }
}

fn from_names(names: &KeymapNames, diagnostics: impl DiagnosticHandler) -> xkb::Keymap {
    let variants = names.variant.split(',').chain(iter::repeat(""));
    let groups: Vec<_> =
        names.layout.split(',').zip(variants).map(|(layout, variant)| Group { layout, variant }).collect();
    let options: Vec<&str> = names.options.iter().map(String::as_str).collect();
    let mut context = Context::builder();
    option_env!("GETAWAY_XKB_ROOT").inspect(|root| context.append_path(root));
    context.build().keymap_from_names(diagnostics, None, None, Some(&groups), Some(&options))
}

struct Missing<'a>(&'a mut bool);

impl DiagnosticHandler for Missing<'_> {
    fn handle(&mut self, diagnostic: Diagnostic) {
        *self.0 |= diagnostic.kind() == DiagnosticKind::FileNotFound;
    }
}

pub fn check_keymap(names: &KeymapNames) -> Result<(), String> {
    let mut missing = names.layout.split(',').any(|layout| layout.trim().is_empty());
    from_names(names, Missing(&mut missing));
    match missing {
        true => Err(format!("no such layout or variant: {:?} with variant {:?}", names.layout, names.variant)),
        false => Ok(()),
    }
}

pub struct Tracker {
    pub keymap: Rc<Keymap>,
    state: State,
    components: Components,
}

impl Tracker {
    pub fn new(keymap: Rc<Keymap>) -> Self {
        Self { state: keymap.machine.create_state(), components: Components::default(), keymap }
    }

    pub fn key(&mut self, key: u32, pressed: bool) -> bool {
        let mut events = vec![];
        let direction = if pressed { Direction::Down } else { Direction::Up };
        self.keymap.machine.handle_key(&mut self.state, &mut events, Keycode::from_evdev(key), direction);
        events.into_iter().fold(false, |changed, e| self.components.apply_event(e) | changed)
    }

    pub fn modifiers(&self) -> [u32; 4] {
        let c = &self.components;
        [c.mods_pressed.0, c.mods_latched.0, c.mods_locked.0, c.group.0]
    }

    pub fn leds(&self) -> Leds {
        let on = |name| self.keymap.indicators.iter().any(|(n, m)| n == name && m.matches(&self.components));
        Leds { num: on("Num Lock"), caps: on("Caps Lock"), scroll: on("Scroll Lock") }
    }

    pub fn keysyms(&self, key: u32) -> Vec<Keysym> {
        let sym = |group| {
            self.keymap.table.lookup(GroupIndex(group), ModifierMask(0), Keycode::from_evdev(key)).into_iter().next()
        };
        [self.components.group.0, 0].into_iter().filter_map(sym).map(|p| p.keysym()).collect()
    }
}
