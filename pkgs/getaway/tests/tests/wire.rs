use wire::*;

use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg};
use std::{
    fs::File,
    io::{IoSlice, Read},
    mem::MaybeUninit,
    os::{
        fd::{AsFd, BorrowedFd},
        unix::net::UnixStream,
    },
};

fn pair() -> (UnixStream, UnixStream) {
    let (client, server) = UnixStream::pair().unwrap();
    server.set_nonblocking(true).unwrap();
    (client, server)
}

fn send(socket: &UnixStream, bytes: &[u8], fds: &[BorrowedFd]) {
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(64))];
    let mut control = SendAncillaryBuffer::new(&mut space);
    if !fds.is_empty() {
        assert!(control.push(SendAncillaryMessage::ScmRights(fds)));
    }
    assert_eq!(sendmsg(socket, &[IoSlice::new(bytes)], &mut control, SendFlags::empty()).unwrap(), bytes.len());
}

fn message(id: u32, opcode: u16, args: &[u32]) -> Vec<u8> {
    let size = (8 + 4 * args.len() as u32) << 16 | u32::from(opcode);
    [id, size].iter().chain(args).flat_map(|w| w.to_ne_bytes()).collect()
}

fn parse(bytes: &[u8], read: impl FnOnce(&mut Args) -> Result<(), Malformed>) -> Result<(), Malformed> {
    let (client, server) = pair();
    send(&client, bytes, &[]);
    let mut input = Input::default();
    input.recv(server.as_fd()).unwrap();
    read(&mut input.message()?.expect("complete message").args)
}

#[test]
fn reassembles_messages_split_across_reads_with_early_descriptors() {
    let (client, server) = pair();
    let file = File::open("/dev/null").unwrap();
    let mut out = Out::default();
    let at = out.begin(3, 1);
    out.string(Some("hello"));
    out.end(at);
    let (writer, mut reader) = UnixStream::pair().unwrap();
    let mut bytes = vec![0; out.len()];
    assert!(out.flush(writer.as_fd()).unwrap());
    reader.read_exact(&mut bytes).unwrap();
    send(&client, &bytes[..6], &[file.as_fd()]);
    let mut input = Input::default();
    input.recv(server.as_fd()).unwrap();
    assert!(input.message().unwrap().is_none());
    send(&client, &bytes[6..], &[]);
    input.recv(server.as_fd()).unwrap();
    let mut msg = input.message().unwrap().unwrap();
    assert_eq!((msg.id, msg.opcode), (3, 1));
    assert_eq!(msg.args.string().unwrap(), "hello");
    assert!(msg.args.fd().is_ok());
    assert!(matches!(msg.args.fd(), Err(Malformed::MissingFd)));
    assert!(matches!(msg.args.uint(), Err(Malformed::Truncated)));
}

#[test]
fn rejects_malformed_headers() {
    for size in [0, 4, 6, (MAX_MESSAGE + 4) as u32] {
        let bytes: Vec<u8> = [1, size << 16].iter().flat_map(|w: &u32| w.to_ne_bytes()).collect();
        assert!(matches!(parse(&bytes, |_| Ok(())), Err(Malformed::BadHeader)), "size {size}");
    }
}

#[test]
fn rejects_arguments_past_the_message_end_and_bad_strings() {
    let truncated = parse(&message(1, 0, &[100]), |args| args.array().map(drop));
    assert!(matches!(truncated, Err(Malformed::Truncated)));
    let unterminated = parse(&message(1, 0, &[4, u32::from_ne_bytes(*b"abcd")]), |args| args.string().map(drop));
    assert!(matches!(unterminated, Err(Malformed::BadString)));
    let invalid = parse(&message(1, 0, &[2, u32::from_ne_bytes([0xff, 0, 0, 0])]), |args| args.string().map(drop));
    assert!(matches!(invalid, Err(Malformed::BadString)));
    let null = parse(&message(1, 0, &[0]), |args| args.object().map(drop));
    assert!(matches!(null, Err(Malformed::NullObject)));
}

#[test]
fn flush_never_sends_descriptors_after_their_messages() {
    let (client, server) = pair();
    client.set_nonblocking(true).unwrap();
    let file = File::open("/dev/null").unwrap();
    let mut out = Out::default();
    for i in 0..2 * MAX_FDS as u32 + 5 {
        let at = out.begin(i + 1, 0);
        out.fd(file.as_fd());
        out.string(Some("x"));
        out.end(at);
    }
    assert!(out.flush(client.as_fd()).unwrap());
    let mut input = Input::default();
    let mut received = 0;
    while received < 2 * MAX_FDS as u32 + 5 {
        input.recv(server.as_fd()).unwrap();
        while let Some(mut msg) = input.message().unwrap() {
            received += 1;
            assert_eq!(msg.id, received);
            assert!(msg.args.fd().is_ok(), "message {received} lacks its descriptor");
            assert_eq!(msg.args.string().unwrap(), "x");
        }
    }
}

#[test]
fn new_ids_must_be_unused_and_client_allocated() {
    let (stream, _peer) = UnixStream::pair().unwrap();
    let mut conn = Connection::new(stream);
    assert!(conn.add(DISPLAY.id, Interface::WlCallback, 1, 0).is_err());
    assert!(conn.add(2, Interface::WlCallback, 1, 0).is_ok());
    assert!(conn.add(2, Interface::WlCallback, 1, 0).is_err());
    assert!(conn.add(SERVER_ID_START, Interface::WlCallback, 1, 0).is_err());
    assert_eq!(conn.add_server(Interface::WlCallback, 1, ()).id, SERVER_ID_START);
    assert!(conn.get(3).is_none());
}

#[test]
fn fixed_rounds() {
    assert_eq!(Fixed::from(0.999).0, 256);
    assert_eq!(Fixed::from(-0.999).0, -256);
}

#[test]
fn refuses_descriptor_floods_and_truncation() {
    let (client, server) = pair();
    let file = File::open("/dev/null").unwrap();
    let mut input = Input::default();
    let mut flood = || {
        send(&client, &[0], &[file.as_fd(); MAX_FDS]);
        input.recv(server.as_fd()).is_ok()
    };
    let accepted = (0..MAX_QUEUED_FDS / MAX_FDS + 1).map(|_| flood()).collect::<Vec<_>>();
    assert_eq!(accepted.iter().filter(|&&ok| ok).count(), MAX_QUEUED_FDS / MAX_FDS);
    assert!(!accepted.last().unwrap());
    let (client, server) = pair();
    send(&client, &[0], &[file.as_fd(); MAX_FDS + 4]);
    assert!(Input::default().recv(server.as_fd()).is_err());
}

#[test]
#[allow(unsafe_code)]
fn a_descriptor_that_cannot_be_duplicated_breaks_the_connection() {
    let (client, _server) = pair();
    let mut out = Out::default();
    let at = out.begin(1, 0);
    out.fd(unsafe { BorrowedFd::borrow_raw(1 << 29) });
    out.end(at);
    assert!(out.flush(client.as_fd()).is_err());
}

#[test]
fn coordinates_are_bounded() {
    let read = |v: i32| {
        parse(&message(1, 0, &[v as u32]), |args| {
            args.coordinate().map(|c| assert!(c == v.signum() * COORDINATE_LIMIT))
        })
    };
    assert!(read(i32::MAX).is_ok() && read(i32::MIN).is_ok());
}
