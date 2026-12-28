use rustix::{
    io::Errno,
    net::{
        RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags, SendAncillaryBuffer, SendAncillaryMessage,
        SendFlags, recvmsg, sendmsg,
    },
};
use std::{
    any::Any,
    collections::{HashMap, VecDeque, hash_map::Entry},
    io::{self, IoSlice, IoSliceMut},
    mem::{self, MaybeUninit},
    os::{
        fd::{AsFd, BorrowedFd, OwnedFd},
        unix::net::UnixStream,
    },
};

include!(concat!(env!("OUT_DIR"), "/protocols.rs"));

pub const MAX_FDS: usize = 28;
pub const COORDINATE_LIMIT: i32 = 1 << 20;
pub const MAX_QUEUED_FDS: usize = 256;
pub const MAX_MESSAGE: usize = 4096;
const MAX_PENDING_OUT: usize = 4 << 20;
pub const SERVER_ID_START: u32 = 0xff00_0000;
pub const DISPLAY: Obj = Obj { id: 1, version: 1 };

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Obj {
    pub id: u32,
    pub version: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fixed(pub i32);

impl From<f64> for Fixed {
    fn from(v: f64) -> Self {
        Fixed((v * 256.0).round() as i32)
    }
}

impl From<Fixed> for f64 {
    fn from(v: Fixed) -> Self {
        f64::from(v.0) / 256.0
    }
}

#[derive(Debug)]
pub struct NewId {
    pub interface: String,
    pub version: u32,
    pub id: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct Cx {
    pub client: u64,
    pub obj: Obj,
    pub data: u32,
}

impl Cx {
    pub fn key(self) -> (u64, u32) {
        (self.client, self.obj.id)
    }

    pub fn surface(self) -> (u64, u32) {
        (self.client, self.data)
    }

    pub fn error(self, code: u32, message: impl Into<String>) -> Error {
        Error::new(self.obj.id, code, message)
    }

    pub fn error_if(self, failed: bool, code: u32, message: &str) -> Res {
        if failed { Err(self.error(code, message)) } else { Ok(()) }
    }
}

pub struct Error {
    pub object: u32,
    pub code: u32,
    pub message: String,
}

impl Error {
    pub fn new(object: u32, code: u32, message: impl Into<String>) -> Self {
        Self { object, code, message: message.into() }
    }

    fn malformed(object: u32, interface: &str, e: Malformed) -> Self {
        Self::new(object, wl_display::error::INVALID_METHOD, format!("{interface}: {e:?}"))
    }
}

pub type Res = Result<(), Error>;

pub trait Reply {
    fn reply(self) -> Res;
}

impl Reply for () {
    fn reply(self) -> Res {
        Ok(())
    }
}

impl Reply for Res {
    fn reply(self) -> Res {
        self
    }
}

pub trait Server {
    fn connection(&mut self, client: u64) -> &mut Connection;
}

#[derive(Debug)]
pub enum Malformed {
    Opcode,
    Truncated,
    NullObject,
    MissingFd,
    BadString,
    BadHeader,
}

pub struct Msg<'a> {
    pub id: u32,
    pub opcode: u16,
    pub args: Args<'a>,
}

pub struct Args<'a> {
    data: &'a [u8],
    fds: &'a mut VecDeque<OwnedFd>,
}

impl Args<'_> {
    pub fn uint(&mut self) -> Result<u32, Malformed> {
        let (word, rest) = self.data.split_first_chunk().ok_or(Malformed::Truncated)?;
        self.data = rest;
        Ok(u32::from_ne_bytes(*word))
    }

    pub fn int(&mut self) -> Result<i32, Malformed> {
        Ok(self.uint()? as i32)
    }

    pub fn coordinate(&mut self) -> Result<i32, Malformed> {
        Ok(self.int()?.clamp(-COORDINATE_LIMIT, COORDINATE_LIMIT))
    }

    pub fn fixed(&mut self) -> Result<Fixed, Malformed> {
        Ok(Fixed(self.int()?))
    }

    pub fn object_opt(&mut self) -> Result<Option<u32>, Malformed> {
        Ok(Some(self.uint()?).filter(|&id| id != 0))
    }

    pub fn object(&mut self) -> Result<u32, Malformed> {
        self.object_opt()?.ok_or(Malformed::NullObject)
    }

    fn bytes(&mut self) -> Result<&[u8], Malformed> {
        let len = self.uint()? as usize;
        let (bytes, rest) = self.data.split_at_checked(len.next_multiple_of(4)).ok_or(Malformed::Truncated)?;
        self.data = rest;
        Ok(&bytes[..len])
    }

    pub fn array(&mut self) -> Result<Vec<u8>, Malformed> {
        self.bytes().map(<[u8]>::to_vec)
    }

    pub fn string_opt(&mut self) -> Result<Option<String>, Malformed> {
        let bytes = self.bytes()?;
        let Some(text) = bytes.strip_suffix(&[0]) else {
            return if bytes.is_empty() { Ok(None) } else { Err(Malformed::BadString) };
        };
        std::str::from_utf8(text).map(|t| Some(t.to_owned())).map_err(|_| Malformed::BadString)
    }

    pub fn string(&mut self) -> Result<String, Malformed> {
        self.string_opt()?.ok_or(Malformed::NullObject)
    }

    pub fn new_id(&mut self) -> Result<NewId, Malformed> {
        Ok(NewId { interface: self.string()?, version: self.uint()?, id: self.object()? })
    }

    pub fn fd(&mut self) -> Result<OwnedFd, Malformed> {
        self.fds.pop_front().ok_or(Malformed::MissingFd)
    }
}

#[derive(Default)]
pub struct Input {
    buf: Vec<u8>,
    start: usize,
    end: usize,
    fds: VecDeque<OwnedFd>,
}

impl Input {
    pub fn recv(&mut self, socket: BorrowedFd) -> io::Result<usize> {
        self.buf.resize(2 * MAX_MESSAGE, 0);
        self.buf.copy_within(self.start..self.end, 0);
        self.end -= self.start;
        self.start = 0;
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MAX_FDS))];
        let mut control = RecvAncillaryBuffer::new(&mut space);
        let flags = RecvFlags::CMSG_CLOEXEC | RecvFlags::DONTWAIT;
        let n = loop {
            match recvmsg(socket, &mut [IoSliceMut::new(&mut self.buf[self.end..])], &mut control, flags) {
                Ok(r) if r.flags.contains(ReturnFlags::CTRUNC) => {
                    return Err(io::Error::other("descriptors truncated"));
                }
                Ok(r) => break r.bytes,
                Err(Errno::INTR) => continue,
                Err(e) => return Err(e.into()),
            }
        };
        for message in control.drain() {
            if let RecvAncillaryMessage::ScmRights(fds) = message {
                self.fds.extend(fds);
            }
        }
        if self.fds.len() > MAX_QUEUED_FDS {
            return Err(io::Error::other("too many queued descriptors"));
        }
        self.end += n;
        Ok(n)
    }

    pub fn message(&mut self) -> Result<Option<Msg<'_>>, Malformed> {
        let Some(header) = self.buf[self.start..self.end].first_chunk::<8>() else {
            return Ok(None);
        };
        let [id, word] = [0, 4].map(|i| u32::from_ne_bytes(header[i..i + 4].try_into().unwrap()));
        let size = (word >> 16) as usize;
        if size < 8 || !size.is_multiple_of(4) || size > MAX_MESSAGE {
            return Err(Malformed::BadHeader);
        }
        if self.end - self.start < size {
            return Ok(None);
        }
        let data = &self.buf[self.start + 8..self.start + size];
        self.start += size;
        Ok(Some(Msg { id, opcode: word as u16, args: Args { data, fds: &mut self.fds } }))
    }
}

#[derive(Default)]
pub struct Out {
    bytes: Vec<u8>,
    fds: VecDeque<(usize, OwnedFd)>,
    message: usize,
    broken: Option<io::Error>,
}

impl Out {
    pub fn begin(&mut self, id: u32, opcode: u16) -> usize {
        let at = self.bytes.len();
        self.message = at;
        self.uint(id);
        self.uint(opcode as u32);
        at
    }

    pub fn end(&mut self, at: usize) {
        let opcode = u32::from_ne_bytes(self.bytes[at + 4..at + 8].try_into().unwrap());
        let size = (self.bytes.len() - at) as u32;
        self.bytes[at + 4..at + 8].copy_from_slice(&(size << 16 | opcode).to_ne_bytes());
    }

    pub fn uint(&mut self, v: u32) {
        self.bytes.extend_from_slice(&v.to_ne_bytes());
    }

    pub fn int(&mut self, v: i32) {
        self.uint(v as u32);
    }

    pub fn fixed(&mut self, v: Fixed) {
        self.int(v.0);
    }

    pub fn array(&mut self, v: &[u8]) {
        self.uint(v.len() as u32);
        self.bytes.extend_from_slice(v);
        self.bytes.resize(self.bytes.len().next_multiple_of(4), 0);
    }

    pub fn string(&mut self, v: Option<&str>) {
        match v {
            None => self.uint(0),
            Some(s) => self.array(&[s.as_bytes(), &[0]].concat()),
        }
    }

    pub fn fd(&mut self, fd: BorrowedFd) {
        match fd.try_clone_to_owned() {
            Ok(fd) => self.fds.push_back((self.message, fd)),
            Err(e) => self.broken = Some(e),
        }
    }

    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    pub fn flush(&mut self, socket: BorrowedFd) -> io::Result<bool> {
        if let Some(e) = self.broken.take() {
            return Err(e);
        }
        while !self.bytes.is_empty() {
            let n_fds = self.fds.len().min(MAX_FDS);
            let limit = self.fds.get(MAX_FDS).map_or(self.bytes.len(), |f| f.0).max(1);
            match self.send(socket, n_fds, limit) {
                Ok(n) => {
                    self.fds.drain(..n_fds);
                    self.bytes.drain(..n);
                    self.fds.iter_mut().for_each(|f| f.0 = f.0.saturating_sub(n));
                    self.message = self.message.saturating_sub(n);
                }
                Err(Errno::AGAIN) => return Ok(false),
                Err(Errno::INTR) => continue,
                Err(e) => return Err(e.into()),
            }
        }
        Ok(true)
    }

    fn send(&self, socket: BorrowedFd, n_fds: usize, limit: usize) -> rustix::io::Result<usize> {
        let fds: Vec<_> = self.fds.iter().take(n_fds).map(|fd| fd.1.as_fd()).collect();
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MAX_FDS))];
        let mut control = SendAncillaryBuffer::new(&mut space);
        if !fds.is_empty() {
            control.push(SendAncillaryMessage::ScmRights(&fds));
        }
        sendmsg(socket, &[IoSlice::new(&self.bytes[..limit])], &mut control, SendFlags::NOSIGNAL | SendFlags::DONTWAIT)
    }
}

pub struct Object {
    pub interface: Interface,
    pub obj: Obj,
    pub data: u32,
    state: Option<Box<dyn Any>>,
}

impl Object {
    pub fn state<T: 'static>(&self) -> Option<&T> {
        self.state.as_deref()?.downcast_ref()
    }

    pub fn state_mut<T: 'static>(&mut self) -> Option<&mut T> {
        self.state.as_deref_mut()?.downcast_mut()
    }

    pub fn set(&mut self, state: impl Any) {
        self.state = Some(Box::new(state));
    }

    pub fn take<T: 'static>(&mut self) -> Option<T> {
        self.state.take_if(|s| s.is::<T>())?.downcast().ok().map(|state| *state)
    }
}

pub struct Connection {
    stream: UnixStream,
    input: Input,
    pub out: Out,
    objects: HashMap<u32, Object>,
    next_server_id: u32,
    writing: bool,
}

impl Connection {
    pub fn new(stream: UnixStream) -> Self {
        let display = Object { interface: Interface::WlDisplay, obj: DISPLAY, data: 0, state: None };
        Self {
            stream,
            input: Input::default(),
            out: Out::default(),
            objects: HashMap::from([(DISPLAY.id, display)]),
            next_server_id: SERVER_ID_START,
            writing: false,
        }
    }

    pub fn add(&mut self, id: u32, interface: Interface, version: u32, data: u32) -> Result<Obj, Error> {
        let obj = Obj { id, version };
        match self.objects.entry(id) {
            Entry::Vacant(e) if id < SERVER_ID_START => e.insert(Object { interface, obj, data, state: None }),
            _ => return Err(Error::new(DISPLAY.id, wl_display::error::INVALID_OBJECT, format!("invalid new id {id}"))),
        };
        Ok(obj)
    }

    pub fn add_server(&mut self, interface: Interface, version: u32, state: impl Any) -> Obj {
        let state: Option<Box<dyn Any>> = Some(Box::new(state));
        loop {
            let obj = Obj { id: self.next_server_id, version };
            self.next_server_id = obj.id.checked_add(1).unwrap_or(SERVER_ID_START);
            if let Entry::Vacant(e) = self.objects.entry(obj.id) {
                e.insert(Object { interface, obj, data: 0, state });
                return obj;
            }
        }
    }

    pub fn get(&self, id: u32) -> Option<&Object> {
        self.objects.get(&id)
    }

    pub fn get_mut(&mut self, id: u32) -> Option<&mut Object> {
        self.objects.get_mut(&id)
    }

    pub fn get_of(&self, id: u32, interface: Interface) -> Option<&Object> {
        self.get(id).filter(|o| o.interface == interface)
    }

    pub fn objects(&self) -> impl Iterator<Item = &Object> {
        self.objects.values()
    }

    pub fn objects_mut(&mut self) -> impl Iterator<Item = &mut Object> {
        self.objects.values_mut()
    }

    pub fn of(&self, interface: Interface) -> impl Iterator<Item = Obj> + '_ {
        self.objects().filter(move |o| o.interface == interface).map(|o| o.obj)
    }

    pub fn each(&mut self, interface: Interface, mut f: impl FnMut(&mut Out, Obj)) {
        for o in self.objects.values().filter(|o| o.interface == interface) {
            f(&mut self.out, o.obj);
        }
    }

    pub fn each_mut(&mut self, mut f: impl FnMut(&mut Out, &mut Object)) {
        self.objects.values_mut().for_each(|o| f(&mut self.out, o));
    }

    pub fn set_data(&mut self, id: u32, data: u32) {
        if let Some(o) = self.objects.get_mut(&id) {
            o.data = data;
        }
    }

    pub fn take_all(&mut self) -> Vec<Object> {
        self.objects.drain().map(|o| o.1).collect()
    }

    fn lookup(&self, client: u64, id: u32) -> Result<(Interface, Cx), Error> {
        let unknown = || Error::new(DISPLAY.id, wl_display::error::INVALID_OBJECT, format!("unknown object {id}"));
        let o = self.get(id).ok_or_else(unknown)?;
        Ok((o.interface, Cx { client, obj: o.obj, data: o.data }))
    }

    pub fn delete(&mut self, id: u32) -> Option<Object> {
        let object = self.objects.remove(&id);
        if object.is_some() && id < SERVER_ID_START {
            wl_display::delete_id(&mut self.out, DISPLAY, id);
        }
        object
    }

    pub fn receive(&mut self) -> io::Result<Input> {
        let mut input = mem::take(&mut self.input);
        match input.recv(self.stream.as_fd()) {
            Ok(0) => Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(_) => Ok(input),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(input),
            Err(e) => Err(e),
        }
    }

    pub fn restore(&mut self, input: Input) {
        self.input = input;
    }

    pub fn post(&mut self, e: &Error) {
        wl_display::error(&mut self.out, DISPLAY, e.object, e.code, &e.message);
        let _ = self.out.flush(self.stream.as_fd());
    }

    pub fn flush(&mut self) -> io::Result<Option<bool>> {
        if self.out.is_empty() && !self.writing {
            return Ok(None);
        }
        let done = self.out.flush(self.stream.as_fd())?;
        if self.out.len() > MAX_PENDING_OUT {
            return Err(io::Error::other("client does not read"));
        }
        Ok((done == self.writing).then(|| {
            self.writing = !done;
            self.writing
        }))
    }
}

impl AsFd for Connection {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.stream.as_fd()
    }
}
