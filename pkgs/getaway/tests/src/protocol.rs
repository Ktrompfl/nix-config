use quick_xml::{Reader, events::Event};
use std::{collections::HashMap, fs, path::Path, sync::OnceLock};

#[derive(Debug)]
pub struct Arg {
    pub name: String,
    pub ty: String,
    pub interface: Option<String>,
}

#[derive(Debug)]
pub struct Message {
    pub name: String,
    pub args: Vec<Arg>,
    pub destructor: bool,
}

#[derive(Debug, Default)]
pub struct Interface {
    pub name: String,
    pub version: u32,
    pub requests: Vec<Message>,
    pub events: Vec<Message>,
    pub enums: HashMap<String, HashMap<String, u32>>,
}

impl Interface {
    pub fn request(&self, name: &str) -> (u16, &Message) {
        let found = self.requests.iter().enumerate().find(|(_, m)| m.name == name);
        let (opcode, message) = found.unwrap_or_else(|| panic!("{} has no request {name}", self.name));
        (opcode as u16, message)
    }

    pub fn value(&self, path: &str) -> u32 {
        let (e, entry) = path.split_once('.').unwrap_or_else(|| panic!("enum path {path} lacks a dot"));
        let values = self.enums.get(e).unwrap_or_else(|| panic!("{} has no enum {e}", self.name));
        *values.get(entry).unwrap_or_else(|| panic!("{}.{e} has no entry {entry}", self.name))
    }
}

pub struct Registry(HashMap<String, Interface>);

impl Registry {
    pub fn get() -> &'static Registry {
        static REGISTRY: OnceLock<Registry> = OnceLock::new();
        REGISTRY.get_or_init(|| {
            let dir = std::env::var("PROTOCOL_DIR").expect("PROTOCOL_DIR is set by the devshell");
            let mut interfaces = HashMap::new();
            load(Path::new(&dir), &mut interfaces);
            Registry(interfaces)
        })
    }

    pub fn interface(&self, name: &str) -> &Interface {
        self.0.get(name).unwrap_or_else(|| panic!("unknown interface {name}"))
    }
}

fn load(dir: &Path, interfaces: &mut HashMap<String, Interface>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            load(&path, interfaces);
        } else if path.extension().is_some_and(|e| e == "xml") {
            for interface in parse(&fs::read_to_string(&path).unwrap()) {
                let newer = interfaces.get(&interface.name).is_none_or(|i| i.version < interface.version);
                if newer {
                    interfaces.insert(interface.name.clone(), interface);
                }
            }
        }
    }
}

fn parse(xml: &str) -> Vec<Interface> {
    let mut reader = Reader::from_str(xml);
    let mut interfaces: Vec<Interface> = vec![];
    let (mut in_event, mut current_enum) = (false, String::new());
    loop {
        let e = match reader.read_event() {
            Ok(Event::Start(e) | Event::Empty(e)) => e,
            Ok(Event::Eof) | Err(_) => return interfaces,
            _ => continue,
        };
        let attr =
            |name: &str| e.try_get_attribute(name).ok().flatten().map(|a| a.unescape_value().unwrap().into_owned());
        let Some(current) = interfaces.last_mut().filter(|_| e.name().as_ref() != b"interface") else {
            if e.name().as_ref() == b"interface" {
                let version = attr("version").map_or(1, |v| v.parse().unwrap());
                interfaces.push(Interface { name: attr("name").unwrap(), version, ..Default::default() });
            }
            continue;
        };
        match e.name().as_ref() {
            tag @ (b"request" | b"event") => {
                in_event = tag == b"event";
                let destructor = attr("type").as_deref() == Some("destructor");
                let message = Message { name: attr("name").unwrap(), args: vec![], destructor };
                if in_event { current.events.push(message) } else { current.requests.push(message) }
            }
            b"arg" => {
                let messages = if in_event { &mut current.events } else { &mut current.requests };
                let arg = Arg { name: attr("name").unwrap(), ty: attr("type").unwrap(), interface: attr("interface") };
                messages.last_mut().unwrap().args.push(arg);
            }
            b"enum" => {
                current_enum = attr("name").unwrap();
                current.enums.insert(current_enum.clone(), HashMap::new());
            }
            b"entry" => {
                let value = attr("value").unwrap();
                let value = match value.strip_prefix("0x") {
                    Some(hex) => u32::from_str_radix(hex, 16).unwrap(),
                    None => value.parse().unwrap(),
                };
                current.enums.get_mut(&current_enum).unwrap().insert(attr("name").unwrap(), value);
            }
            _ => {}
        }
    }
}
