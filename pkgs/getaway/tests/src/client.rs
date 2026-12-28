use crate::protocol::{Interface, Registry};
use rustix::{
    event::{PollFd, PollFlags, poll},
    net::{
        RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer, SendAncillaryMessage, SendFlags,
        recvmsg, sendmsg,
    },
};
use std::{
    collections::{HashMap, VecDeque},
    fmt,
    io::{IoSlice, IoSliceMut},
    mem::MaybeUninit,
    os::{
        fd::{AsFd, BorrowedFd, OwnedFd},
        unix::net::UnixStream,
    },
    path::Path,
    time::{Duration, Instant},
};

pub const TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Id(pub u32);

pub const DISPLAY: Id = Id(1);

#[derive(Debug)]
pub enum Value {
    Int(i32),
    Uint(u32),
    Fixed(f64),
    Str(Option<String>),
    Obj(Option<Id>),
    Array(Vec<u8>),
    Fd(OwnedFd),
    NewId(Id),
    Bind(String, u32, Id),
}

impl From<i32> for Value {
    fn from(v: i32) -> Self {
        Value::Int(v)
    }
}

impl From<u32> for Value {
    fn from(v: u32) -> Self {
        Value::Uint(v)
    }
}

impl From<f64> for Value {
    fn from(v: f64) -> Self {
        Value::Fixed(v)
    }
}

impl From<&str> for Value {
    fn from(v: &str) -> Self {
        Value::Str(Some(v.into()))
    }
}

impl From<Option<&str>> for Value {
    fn from(v: Option<&str>) -> Self {
        Value::Str(v.map(Into::into))
    }
}

impl From<Id> for Value {
    fn from(v: Id) -> Self {
        Value::Obj(Some(v))
    }
}

impl From<Option<Id>> for Value {
    fn from(v: Option<Id>) -> Self {
        Value::Obj(v)
    }
}

impl From<Vec<u8>> for Value {
    fn from(v: Vec<u8>) -> Self {
        Value::Array(v)
    }
}

impl From<OwnedFd> for Value {
    fn from(v: OwnedFd) -> Self {
        Value::Fd(v)
    }
}

impl From<BorrowedFd<'_>> for Value {
    fn from(v: BorrowedFd) -> Self {
        Value::Fd(v.try_clone_to_owned().unwrap())
    }
}

#[macro_export]
macro_rules! args {
    ($($a:expr),* $(,)?) => { vec![$($crate::client::Value::from($a)),*] };
}

pub struct Event {
    pub obj: Id,
    pub interface: &'static str,
    pub name: &'static str,
    pub args: Vec<Value>,
}

impl Event {
    pub fn is(&self, obj: Id, name: &str) -> bool {
        self.obj == obj && self.name == name
    }

    pub fn int(&self, i: usize) -> i32 {
        match self.args[i] {
            Value::Int(v) => v,
            Value::Uint(v) => v as i32,
            ref v => panic!("{self:?}: argument {i} is {v:?}"),
        }
    }

    pub fn uint(&self, i: usize) -> u32 {
        self.int(i) as u32
    }

    pub fn fixed(&self, i: usize) -> f64 {
        match self.args[i] {
            Value::Fixed(v) => v,
            ref v => panic!("{self:?}: argument {i} is {v:?}"),
        }
    }

    pub fn str(&self, i: usize) -> Option<&str> {
        match &self.args[i] {
            Value::Str(v) => v.as_deref(),
            v => panic!("{self:?}: argument {i} is {v:?}"),
        }
    }

    pub fn obj(&self, i: usize) -> Option<Id> {
        match self.args[i] {
            Value::Obj(v) => v,
            Value::NewId(v) => Some(v),
            ref v => panic!("{self:?}: argument {i} is {v:?}"),
        }
    }

    pub fn array(&self, i: usize) -> &[u8] {
        match &self.args[i] {
            Value::Array(v) => v,
            v => panic!("{self:?}: argument {i} is {v:?}"),
        }
    }

    pub fn words(&self, i: usize) -> Vec<u32> {
        self.array(i).chunks_exact(4).map(|c| u32::from_ne_bytes(c.try_into().unwrap())).collect()
    }

    pub fn fd(&self, i: usize) -> BorrowedFd<'_> {
        match &self.args[i] {
            Value::Fd(v) => v.as_fd(),
            v => panic!("{self:?}: argument {i} is {v:?}"),
        }
    }
}

impl fmt::Debug for Event {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}@{}.{}{:?}", self.interface, self.obj.0, self.name, self.args)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProtocolError {
    pub object: Id,
    pub interface: String,
    pub code: u32,
    pub message: String,
}

struct Object {
    interface: &'static Interface,
    version: u32,
    zombie: bool,
}

pub struct Client {
    stream: UnixStream,
    objects: HashMap<u32, Object>,
    free: Vec<u32>,
    next_id: u32,
    input: Vec<u8>,
    fds: VecDeque<OwnedFd>,
    pub events: Vec<Event>,
    seen: usize,
    pub error: Option<ProtocolError>,
    pub closed: bool,
    broken: bool,
    pub reuse_ids: bool,
    pub registry: Id,
    pub globals: Vec<(u32, String, u32)>,
}

impl Client {
    pub fn connect(path: &Path) -> Self {
        let stream = UnixStream::connect(path).unwrap_or_else(|e| panic!("connect {}: {e}", path.display()));
        stream.set_nonblocking(true).unwrap();
        let display = Object { interface: Registry::get().interface("wl_display"), version: 1, zombie: false };
        let mut client = Client {
            stream,
            objects: HashMap::from([(1, display)]),
            free: vec![],
            next_id: 2,
            input: vec![],
            fds: VecDeque::new(),
            events: vec![],
            seen: 0,
            error: None,
            closed: false,
            broken: false,
            reuse_ids: false,
            registry: Id(0),
            globals: vec![],
        };
        client.registry = client.send(DISPLAY, "get_registry", args![]);
        client.roundtrip();
        let globals = client.events.iter().filter(|e| e.is(client.registry, "global"));
        client.globals = globals.map(|e| (e.uint(0), e.str(1).unwrap().to_owned(), e.uint(2))).collect();
        client
    }

    pub fn global(&self, interface: &str) -> Option<(u32, u32)> {
        self.globals.iter().find(|g| g.1 == interface).map(|g| (g.0, g.2))
    }

    pub fn bind_global(&mut self, name: u32, version: u32) -> Id {
        let (_, interface, _) = self.globals.iter().find(|g| g.0 == name).expect("advertised global").clone();
        let id = self.alloc();
        self.register(id, &interface, version);
        self.request(self.registry, "bind", vec![Value::Uint(name), Value::Bind(interface, version, id)]);
        id
    }

    pub fn globals_of(&self, interface: &str) -> Vec<u32> {
        self.globals.iter().filter(|g| g.1 == interface).map(|g| g.0).collect()
    }

    pub fn try_bind(&mut self, interface: &str, version: u32) -> Option<Id> {
        let (name, advertised) = self.global(interface)?;
        assert!(version <= advertised, "{interface} is advertised at version {advertised}, wanted {version}");
        let id = self.alloc();
        self.register(id, interface, version);
        self.request(self.registry, "bind", vec![Value::Uint(name), Value::Bind(interface.into(), version, id)]);
        Some(id)
    }

    pub fn bind(&mut self, interface: &str, version: u32) -> Id {
        self.try_bind(interface, version).unwrap_or_else(|| panic!("{interface} is not advertised"))
    }

    pub fn bind_latest(&mut self, interface: &str) -> Id {
        let version = self.global(interface).unwrap_or_else(|| panic!("{interface} is not advertised")).1;
        self.bind(interface, version)
    }

    fn alloc(&mut self) -> Id {
        let reused = if self.reuse_ids { self.free.pop() } else { None };
        Id(reused.unwrap_or_else(|| {
            self.next_id += 1;
            self.next_id - 1
        }))
    }

    fn register(&mut self, id: Id, interface: &str, version: u32) {
        let interface = Registry::get().interface(interface);
        self.objects.insert(id.0, Object { interface, version, zombie: false });
    }

    pub fn interface(&self, obj: Id) -> &'static Interface {
        self.objects.get(&obj.0).unwrap_or_else(|| panic!("unknown object {}", obj.0)).interface
    }

    pub fn version(&self, obj: Id) -> u32 {
        self.objects[&obj.0].version
    }

    pub fn value(&self, interface: &str, path: &str) -> u32 {
        Registry::get().interface(interface).value(path)
    }

    pub fn send(&mut self, obj: Id, name: &str, mut args: Vec<Value>) -> Id {
        let interface = self.interface(obj);
        let version = self.version(obj);
        let (_, message) = interface.request(name);
        let mut created = Id(0);
        for (i, arg) in message.args.iter().enumerate() {
            if let ("new_id", Some(new)) = (arg.ty.as_str(), &arg.interface) {
                created = self.alloc();
                self.register(created, new, version);
                args.insert(i.min(args.len()), Value::NewId(created));
            }
        }
        if message.destructor
            && let Some(o) = self.objects.get_mut(&obj.0)
        {
            o.zombie = true;
        }
        self.request(obj, name, args);
        created
    }

    pub fn request(&mut self, obj: Id, name: &str, args: Vec<Value>) {
        let (opcode, _) = self.interface(obj).request(name);
        let mut body = vec![];
        let mut fds = vec![];
        for arg in args {
            match arg {
                Value::Int(v) => body.extend(v.to_ne_bytes()),
                Value::Uint(v) => body.extend(v.to_ne_bytes()),
                Value::Fixed(v) => body.extend(((v * 256.0).round() as i32).to_ne_bytes()),
                Value::Obj(v) => body.extend(v.map_or(0, |v| v.0).to_ne_bytes()),
                Value::NewId(v) => body.extend(v.0.to_ne_bytes()),
                Value::Str(v) => string(&mut body, v.as_deref()),
                Value::Array(v) => array(&mut body, &v),
                Value::Fd(fd) => fds.push(fd),
                Value::Bind(interface, version, id) => {
                    string(&mut body, Some(&interface));
                    body.extend(version.to_ne_bytes());
                    body.extend(id.0.to_ne_bytes());
                }
            }
        }
        let mut bytes = obj.0.to_ne_bytes().to_vec();
        bytes.extend((((body.len() as u32 + 8) << 16) | u32::from(opcode)).to_ne_bytes());
        bytes.extend(body);
        self.raw(&bytes, &fds);
    }

    pub fn raw(&mut self, bytes: &[u8], fds: &[OwnedFd]) {
        let fds: Vec<BorrowedFd> = fds.iter().map(|f| f.as_fd()).collect();
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(28))];
        let mut control = SendAncillaryBuffer::new(&mut space);
        if !fds.is_empty() {
            assert!(control.push(SendAncillaryMessage::ScmRights(&fds)));
        }
        let mut sent = 0;
        let deadline = Instant::now() + TIMEOUT;
        while sent < bytes.len() && !self.closed && !self.broken {
            match sendmsg(&self.stream, &[IoSlice::new(&bytes[sent..])], &mut control, SendFlags::NOSIGNAL) {
                Ok(n) => {
                    sent += n;
                    control.clear();
                }
                Err(rustix::io::Errno::AGAIN) => {
                    assert!(Instant::now() < deadline, "the compositor stopped reading");
                    self.read(Some(Duration::from_millis(10)));
                }
                Err(_) => self.broken = true,
            }
        }
    }

    pub fn read(&mut self, timeout: Option<Duration>) -> bool {
        if self.closed {
            return false;
        }
        let timeout = timeout.map(|t| rustix::event::Timespec::try_from(t).unwrap());
        let mut pfd = [PollFd::new(&self.stream, PollFlags::IN)];
        if poll(&mut pfd, timeout.as_ref()).unwrap_or(0) == 0 {
            return false;
        }
        let mut buf = [0u8; 8192];
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(28))];
        let mut control = RecvAncillaryBuffer::new(&mut space);
        match recvmsg(&self.stream, &mut [IoSliceMut::new(&mut buf)], &mut control, RecvFlags::CMSG_CLOEXEC) {
            Ok(r) if r.bytes == 0 => self.closed = true,
            Ok(r) => {
                for message in control.drain() {
                    if let RecvAncillaryMessage::ScmRights(fds) = message {
                        self.fds.extend(fds);
                    }
                }
                self.input.extend_from_slice(&buf[..r.bytes]);
                self.decode();
            }
            Err(rustix::io::Errno::AGAIN) => {}
            Err(_) => self.closed = true,
        }
        true
    }

    fn decode(&mut self) {
        while self.input.len() >= 8 {
            let header_word = |at: usize| u32::from_ne_bytes(self.input[at..at + 4].try_into().unwrap());
            let (id, header) = (header_word(0), header_word(4));
            let size = (header >> 16) as usize;
            assert!(size >= 8, "malformed event header from the compositor");
            if self.input.len() < size {
                return;
            }
            let body: Vec<u8> = self.input[8..size].to_vec();
            self.input.drain(..size);
            let opcode = (header & 0xffff) as usize;
            let Some(object) = self.objects.get(&id) else {
                panic!("event {opcode} for unknown object {id}");
            };
            let interface = object.interface;
            let zombie = object.zombie;
            let version = object.version;
            let message =
                interface.events.get(opcode).unwrap_or_else(|| panic!("{} has no event {opcode}", interface.name));
            let mut args = vec![];
            let mut at = 0;
            fn word(body: &[u8], at: &mut usize) -> u32 {
                let w = u32::from_ne_bytes(body[*at..*at + 4].try_into().expect("event shorter than its signature"));
                *at += 4;
                w
            }
            for arg in &message.args {
                let value = match arg.ty.as_str() {
                    "int" => Value::Int(word(&body, &mut at) as i32),
                    "uint" => Value::Uint(word(&body, &mut at)),
                    "fixed" => Value::Fixed(f64::from(word(&body, &mut at) as i32) / 256.0),
                    "object" => Value::Obj(Some(Id(word(&body, &mut at))).filter(|i| i.0 != 0)),
                    "new_id" => {
                        let new = Id(word(&body, &mut at));
                        let created = arg.interface.as_deref().expect("events create typed objects");
                        self.objects.insert(
                            new.0,
                            Object { interface: Registry::get().interface(created), version, zombie: false },
                        );
                        Value::NewId(new)
                    }
                    "fd" => Value::Fd(self.fds.pop_front().expect("event fd missing")),
                    ty @ ("string" | "array") => {
                        let len = word(&body, &mut at) as usize;
                        let bytes = body[at..at + len].to_vec();
                        at += len.next_multiple_of(4);
                        match ty {
                            "string" if len == 0 => Value::Str(None),
                            "string" => Value::Str(Some(String::from_utf8(bytes[..len - 1].to_vec()).unwrap())),
                            _ => Value::Array(bytes),
                        }
                    }
                    ty => panic!("unknown type {ty}"),
                };
                args.push(value);
            }
            assert_eq!(at, body.len(), "{}.{} longer than its signature", interface.name, message.name);
            let event = Event { obj: Id(id), interface: &interface.name, name: &message.name, args };
            if id == 1 && message.name == "error" {
                let object = event.obj(0).unwrap_or(Id(0));
                let culprit = self.objects.get(&object.0).map_or("?".into(), |o| o.interface.name.clone());
                let message = event.str(2).unwrap_or_default().to_owned();
                self.error = Some(ProtocolError { object, interface: culprit, code: event.uint(1), message });
            }
            if id == 1 && message.name == "delete_id" {
                let deleted = event.uint(0);
                self.objects.remove(&deleted);
                self.free.push(deleted);
            }
            if !zombie {
                self.events.push(event);
            }
        }
    }

    pub fn roundtrip(&mut self) {
        let callback = self.send(DISPLAY, "sync", args![]);
        self.wait(|e| e.is(callback, "done"));
    }

    pub fn try_roundtrip(&mut self) -> bool {
        let callback = self.send(DISPLAY, "sync", args![]);
        self.try_wait(|e| e.is(callback, "done")).is_some()
    }

    pub fn forget(&mut self) {
        self.events.clear();
        self.seen = 0;
    }

    pub fn try_wait(&mut self, mut f: impl FnMut(&Event) -> bool) -> Option<usize> {
        let deadline = Instant::now() + TIMEOUT;
        let mut from = self.seen;
        loop {
            if let Some(i) = self.events[from..].iter().position(&mut f) {
                self.seen = self.seen.max(from + i + 1);
                return Some(from + i);
            }
            from = self.events.len();
            if self.error.is_some() || self.closed {
                return None;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "timed out waiting for an event; got {:?}", &self.events[self.seen..]);
            self.read(Some(left));
        }
    }

    pub fn wait(&mut self, f: impl FnMut(&Event) -> bool) -> &Event {
        match self.try_wait(f) {
            Some(i) => &self.events[i],
            None => panic!("connection ended while waiting: {:?}", self.error),
        }
    }

    pub fn expect_error(&mut self, obj: Id, interface: &str, code: &str) {
        let code = self.value(interface, code);
        let _ = self.try_roundtrip();
        let error = self.error.clone().unwrap_or_else(|| panic!("expected {interface} error {code}, got none"));
        assert_eq!((error.object, error.code), (obj, code), "unexpected error {error:?}");
    }

    pub fn expect_display_error(&mut self, code: &str) {
        self.expect_error(DISPLAY, "wl_display", code);
    }

    pub fn ok(&mut self) {
        assert!(self.try_roundtrip(), "connection failed: {:?}", self.error);
    }

    pub fn since(&self, mark: usize) -> &[Event] {
        &self.events[mark..]
    }

    pub fn mark(&self) -> usize {
        self.events.len()
    }

    pub fn find(&self, obj: Id, name: &str) -> Vec<&Event> {
        self.events.iter().filter(|e| e.is(obj, name)).collect()
    }

    pub fn last(&self, obj: Id, name: &str) -> Option<&Event> {
        self.events.iter().rev().find(|e| e.is(obj, name))
    }

    pub fn count(&self, obj: Id, name: &str) -> usize {
        self.events.iter().filter(|e| e.is(obj, name)).count()
    }

    pub fn live(&self) -> Vec<Id> {
        let mut ids: Vec<Id> = self.objects.iter().filter(|o| !o.1.zombie).map(|o| Id(*o.0)).collect();
        ids.sort();
        ids
    }

    pub fn alive(&self, obj: Id) -> bool {
        self.objects.get(&obj.0).is_some_and(|o| !o.zombie)
    }
}

fn string(body: &mut Vec<u8>, v: Option<&str>) {
    match v {
        None => body.extend(0u32.to_ne_bytes()),
        Some(s) => {
            body.extend((s.len() as u32 + 1).to_ne_bytes());
            body.extend(s.as_bytes());
            body.push(0);
            body.resize(body.len().next_multiple_of(4), 0);
        }
    }
}

fn array(body: &mut Vec<u8>, v: &[u8]) {
    body.extend((v.len() as u32).to_ne_bytes());
    body.extend(v);
    body.resize(body.len().next_multiple_of(4), 0);
}
