use crate::cli::{Action, Bind};
use clap::Parser;
use serde::Deserialize;
use server::{Capability, InputConfig, InputDevice, KeymapNames, OutputConfig, OutputInfo, Repeat};
use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
    rc::Rc,
};
use toml::{Table, Value};
use wm::{ALT, CTRL, Keysym, LOGO, Mods, SHIFT, Theme};

pub const DEFAULT: &str = include_str!("default.toml");
const MOD: Mods = 1 << 31;
const WORKSPACES: usize = 10;

pub type Binds = BTreeMap<Chord, Bind>;

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct Config {
    pub r#mod: Chord,
    pub window_management_key: Chord,
    pub xwayland: bool,
    pub keymap: KeymapNames,
    pub repeat: Repeat,
    pub theme: Theme,
    pub outputs: BTreeMap<String, OutputConfig>,
    pub inputs: BTreeMap<String, InputConfig>,
    pub permissions: BTreeMap<String, Vec<Capability>>,
    pub binds: Binds,
    pub pick_binds: Binds,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(try_from = "String")]
pub struct Chord {
    pub mods: Mods,
    pub key: Option<Keysym>,
}

impl TryFrom<String> for Chord {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        let mut chord = Chord::default();
        for part in text.split('+') {
            if chord.key.is_some() {
                return Err(format!("the key comes last in {text:?}"));
            }
            match part.to_ascii_lowercase().as_str() {
                "mod" => chord.mods |= MOD,
                "super" | "logo" => chord.mods |= LOGO,
                "alt" => chord.mods |= ALT,
                "ctrl" | "control" => chord.mods |= CTRL,
                "shift" => chord.mods |= SHIFT,
                _ => {
                    let key = Keysym::from_str_insensitive(part);
                    chord.key = Some(key.ok_or_else(|| format!("unknown key {part:?} in {text:?}"))?);
                }
            }
        }
        Ok(chord)
    }
}

impl Chord {
    fn resolve(self, modifier: Mods) -> Self {
        let mods = if self.mods & MOD != 0 { self.mods & !MOD | modifier } else { self.mods };
        Self { mods, ..self }
    }

    fn modifiers(self, option: &str) -> Result<Mods, String> {
        match self {
            Chord { mods, key: None } if mods & MOD == 0 => Ok(mods),
            _ => Err(format!("{option} takes only modifiers: Super, Alt, Ctrl or Shift")),
        }
    }
}

impl TryFrom<String> for Bind {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        let (mut words, mut rest) = (vec![], text.trim());
        while let Some((word, tail)) = rest.split_once(char::is_whitespace) {
            words.push(word);
            rest = tail.trim_start();
            if word == "exec" {
                break;
            }
        }
        words.extend(Some(rest).filter(|r| !r.is_empty()));
        if words.is_empty() {
            return Err("empty binding, use \"none\" to remove a default".into());
        }
        Bind::try_parse_from(words).map_err(|e| {
            let text = e.to_string();
            let text = text.split("\n\nUsage").next().unwrap_or_default();
            text.trim_start_matches("error: ").to_string()
        })
    }
}

impl<'de> Deserialize<'de> for Bind {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d)?.try_into().map_err(serde::de::Error::custom)
    }
}

pub fn default_path() -> Option<PathBuf> {
    let variable = |name| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let base = variable("XDG_CONFIG_HOME").or_else(|| Some(variable("HOME")?.join(".config")))?;
    Some(base.join("getaway/config.toml"))
}

fn merge(base: &mut Table, newer: Table) {
    for (key, value) in newer {
        match (base.get_mut(&key), value) {
            (Some(Value::Table(base)), Value::Table(newer)) => merge(base, newer),
            (_, value) => drop(base.insert(key, value)),
        }
    }
}

fn layered<T: Clone + Default>(rules: &BTreeMap<String, T>, names: &[&str], merge: fn(T, T) -> T) -> T {
    names.iter().filter_map(|&name| rules.get(name)).cloned().fold(T::default(), merge)
}

impl Config {
    pub fn load(path: Option<&Path>) -> Result<Self, String> {
        let default = default_path();
        let Some(file) = path.or(default.as_deref()) else { return Self::parse("") };
        match std::fs::read_to_string(file) {
            Ok(text) => Self::parse(&text).map_err(|e| format!("{}: {e}", file.display())),
            Err(e) if path.is_none() && e.kind() == std::io::ErrorKind::NotFound => Self::parse(""),
            Err(e) => Err(format!("{}: {e}", file.display())),
        }
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let user: Config = toml::from_str(text).map_err(|e| e.to_string())?;
        let table: Table = text.parse().map_err(|e: toml::de::Error| e.to_string())?;
        let defaults: Config = toml::from_str(DEFAULT).map_err(|e| e.to_string())?;
        let mut merged: Table = DEFAULT.parse().map_err(|e: toml::de::Error| e.to_string())?;
        merge(&mut merged, table.clone());
        let mut config: Config = merged.try_into().map_err(|e| e.to_string())?;

        let modifier = config.r#mod.modifiers("mod")?;
        config.window_management_key.mods =
            config.window_management_key.resolve(modifier).modifiers("window-management-key")?;
        let binds = |option: &str, defaults: Binds, user: Binds| {
            let resolve = |binds: Binds| binds.into_iter().map(|(chord, bind)| (chord.resolve(modifier), bind));
            if let Some((chord, _)) = user.iter().find(|(c, _)| c.key.is_none()) {
                return Err(format!("a binding in [{option}] has no key, only modifiers: {chord:?}"));
            }
            let user: Binds = resolve(user).collect();
            if table.get(option).and_then(Value::as_table).is_some_and(|t| t.len() != user.len()) {
                return Err(format!("[{option}] binds the same key twice, in different spellings"));
            }
            let mut binds: Binds = resolve(defaults).chain(user).collect();
            binds.retain(|_, b| b.action != Action::None);
            for bind in binds.values_mut().filter(|b| matches!(b.action, Action::SwitchVt { .. })) {
                (bind.locked, bind.inhibitable) = (true, false);
            }
            Ok(binds)
        };
        config.binds = binds("binds", defaults.binds, user.binds)?;
        config.pick_binds = binds("pick-binds", defaults.pick_binds, user.pick_binds)?;
        config.check()?;
        Ok(config)
    }

    fn check(&self) -> Result<(), String> {
        let vt = |b: &Bind| if let Action::SwitchVt { number } = b.action { Some(number) } else { None };
        if self.binds.values().filter_map(vt).collect::<HashSet<_>>().len() < 2 {
            return Err("no way out of getaway: [binds] needs `switch-vt` for at least two virtual terminals, \
                        as in \"Ctrl+Alt+F1\" = \"switch-vt 1\""
                .into());
        }
        for (name, output) in &self.outputs {
            if output.workspaces.iter().flatten().any(|&w| w >= WORKSPACES) {
                return Err(format!("outputs.{name}: workspaces are 0 to {}", WORKSPACES - 1));
            }
            if output.scale.is_some_and(|s| !(s > 0.0 && s.is_finite())) {
                return Err(format!("outputs.{name}: scale must be positive"));
            }
        }
        if self.theme.border_width < 0 {
            return Err("theme: border-width must not be negative".into());
        }
        Ok(())
    }

    pub fn output(&self, info: &OutputInfo) -> OutputConfig {
        let identity = format!("{} {} {}", info.make, info.model, info.serial);
        layered(&self.outputs, &["*", &info.model, &identity, &info.name], OutputConfig::merge)
    }

    pub fn input(&self, device: &InputDevice) -> InputConfig {
        layered(&self.inputs, &["*", device.kind.name(), device.name], InputConfig::merge)
    }

    pub fn server(&self) -> server::Config {
        let config = Rc::new(self.clone());
        let (outputs, input, permissions) = (config.clone(), config.clone(), config);
        server::Config {
            client_caps: Rc::new(move |name| {
                permissions.permissions.get(name).into_iter().flatten().fold(0, |caps, &c| caps | c as server::Caps)
            }),
            xwayland: self.xwayland,
            keymap: Some(self.keymap.clone()),
            repeat: self.repeat,
            input: Rc::new(move |device| input.input(device)),
            outputs: Rc::new(move |info| outputs.output(info)),
        }
    }
}
