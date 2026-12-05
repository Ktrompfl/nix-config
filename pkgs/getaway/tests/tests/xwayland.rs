use getaway_tests::*;
use std::{
    collections::HashMap,
    os::unix::{fs::FileTypeExt, net::UnixStream},
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, OnceLock},
    time::{Duration, Instant},
};

const SCRIPT: &str = r#"
dir="$GETAWAY_FAKE_XWAYLAND"
mode=$(cat "$dir/mode" 2>/dev/null)
n=$(cat "$dir/spawns" 2>/dev/null || echo 0)
n=$((n + 1))
echo "$n" > "$dir/spawns"
{
    echo "pid $$"
    echo "args $*"
    echo "display ${DISPLAY-unset}"
    for fd in /proc/$$/fd/*; do
        echo "fd ${fd##*/} $(readlink "$fd")"
    done
} > "$dir/spawn-$n.tmp"
mv "$dir/spawn-$n.tmp" "$dir/spawn-$n"
case "$mode" in
    exit) exit 1 ;;
    *) exec sleep 1000 ;;
esac
"#;

struct Fake {
    dir: PathBuf,
}

static FAKE: OnceLock<Fake> = OnceLock::new();
static SERIAL: Mutex<()> = Mutex::new(());

fn find(program: &str) -> PathBuf {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .map(|d| d.join(program))
        .find(|p| p.exists())
        .unwrap_or_else(|| panic!("no {program} in PATH"))
}

fn fake() -> &'static Fake {
    FAKE.get_or_init(|| {
        let base = std::env::var_os("TMPDIR").map_or_else(std::env::temp_dir, PathBuf::from);
        let dir = base.join(format!("getaway-fake-xwayland-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let script = format!("#!{}\n{SCRIPT}", find("sh").display());
        let satellite = bin.join("xwayland-satellite");
        std::fs::write(&satellite, script).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&satellite, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = std::env::var_os("PATH").unwrap_or_default();
        let joined = std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&path))).unwrap();
        unsafe {
            std::env::set_var("PATH", joined);
            std::env::set_var("GETAWAY_FAKE_XWAYLAND", &dir);
        }
        Fake { dir }
    })
}

struct Scenario {
    _serial: MutexGuard<'static, ()>,
    dir: &'static Path,
}

impl Scenario {
    fn new(mode: &str) -> Scenario {
        let serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = fake().dir.as_path();
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            if entry.file_name() != "bin" {
                let _ = std::fs::remove_file(entry.path());
            }
        }
        std::fs::write(dir.join("mode"), mode).unwrap();
        Scenario { _serial: serial, dir }
    }

    fn mode(&self, mode: &str) {
        std::fs::write(self.dir.join("mode"), mode).unwrap();
    }

    fn spawns(&self) -> usize {
        std::fs::read_to_string(self.dir.join("spawns")).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0)
    }

    fn spawn(&self, n: usize) -> Option<Spawn> {
        let text = std::fs::read_to_string(self.dir.join(format!("spawn-{n}"))).ok()?;
        let mut spawn = Spawn { pid: 0, args: vec![], display: String::new(), fds: HashMap::new() };
        for line in text.lines() {
            let (key, value) = line.split_once(' ').unwrap_or((line, ""));
            match key {
                "pid" => spawn.pid = value.parse().unwrap(),
                "args" => spawn.args = value.split_whitespace().map(String::from).collect(),
                "display" => spawn.display = value.to_owned(),
                "fd" => {
                    let (fd, target) = value.split_once(' ').unwrap_or((value, ""));
                    spawn.fds.insert(fd.parse().unwrap(), target.to_owned());
                }
                _ => {}
            }
        }
        Some(spawn)
    }

    fn wait_spawn(&self, n: usize) -> Spawn {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(spawn) = self.spawn(n) {
                return spawn;
            }
            assert!(Instant::now() < deadline, "xwayland-satellite was not started (spawn {n})");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[derive(Debug)]
struct Spawn {
    pid: u32,
    args: Vec<String>,
    display: String,
    fds: HashMap<i32, String>,
}

impl Spawn {
    fn number(&self) -> u32 {
        self.args[0].strip_prefix(':').and_then(|n| n.parse().ok()).expect("a :N display argument")
    }

    fn listen_fds(&self) -> Vec<i32> {
        assert_eq!(self.args.len(), 5, "unexpected arguments {:?}", self.args);
        assert_eq!((self.args[1].as_str(), self.args[3].as_str()), ("-listenfd", "-listenfd"), "{:?}", self.args);
        vec![self.args[2].parse().unwrap(), self.args[4].parse().unwrap()]
    }

    fn alive(&self) -> bool {
        std::fs::read_to_string(format!("/proc/{}/stat", self.pid))
            .is_ok_and(|s| s.rsplit(')').next().is_some_and(|rest| !rest.trim_start().starts_with('Z')))
    }
}

fn lock_file(n: u32) -> PathBuf {
    PathBuf::from(format!("/tmp/.X{n}-lock"))
}

fn socket_file(n: u32) -> PathBuf {
    PathBuf::from(format!("/tmp/.X11-unix/X{n}"))
}

fn unix_sockets() -> HashMap<String, String> {
    let table = std::fs::read_to_string("/proc/net/unix").unwrap_or_default();
    let rows = table.lines().skip(1).filter_map(|line| {
        let fields: Vec<&str> = line.split_whitespace().collect();
        Some((fields.get(7)?.to_string(), fields.get(6)?.to_string()))
    });
    rows.collect()
}

fn until(what: &str, timeout: Duration, mut f: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while !f() {
        assert!(Instant::now() < deadline, "timed out waiting until {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn compositor() -> Compositor {
    Compositor::with(Options { xwayland: true, ..Default::default() })
}

fn kill(pid: u32) {
    let _ = std::process::Command::new(find("kill")).arg(pid.to_string()).status();
}

#[test]
fn satellite_gets_the_display_and_both_listening_sockets_and_nothing_else() {
    let s = Scenario::new("stay");
    let comp = compositor();
    let spawn = s.wait_spawn(1);
    let n = spawn.number();
    let fds = spawn.listen_fds();
    assert_eq!(spawn.display, "unset", "xwayland-satellite inherited DISPLAY");
    let lock = std::fs::read_to_string(lock_file(n)).expect("the X lock file exists");
    assert_eq!(lock.trim().parse::<u32>().ok(), Some(std::process::id()), "the lock file names the server");
    let meta = std::fs::metadata(socket_file(n)).expect("the X socket exists");
    assert!(meta.file_type().is_socket());
    let sockets = unix_sockets();
    let path = socket_file(n).display().to_string();
    let expected: Vec<String> = [format!("@{path}"), path.clone()]
        .iter()
        .map(|p| format!("socket:[{}]", sockets.get(p).unwrap_or_else(|| panic!("no listening socket {p}"))))
        .collect();
    let mut passed: Vec<String> = fds.iter().map(|fd| spawn.fds.get(fd).cloned().unwrap_or_default()).collect();
    passed.sort();
    let mut wanted = expected.clone();
    wanted.sort();
    assert_eq!(passed, wanted, "the -listenfd descriptors are not the X sockets");
    let leaked: Vec<(&i32, &String)> = spawn
        .fds
        .iter()
        .filter(|(fd, _)| **fd > 2 && !fds.contains(fd))
        .filter(|(_, target)| {
            target.starts_with("socket:") || target.starts_with("anon_inode:") || target.contains("/dev/dri")
        })
        .collect();
    assert!(leaked.is_empty(), "the server leaked descriptors into xwayland-satellite: {leaked:?}");
    assert!(UnixStream::connect(socket_file(n)).is_ok(), "the X socket does not accept connections");
    comp.alive_and_serving();
    drop(comp);
    assert!(!lock_file(n).exists() && !socket_file(n).exists(), "display :{n} files survived shutdown");
    until("the satellite is gone after shutdown", Duration::from_secs(2), || !spawn.alive());
}

#[test]
fn satellite_is_restarted_on_the_same_display_when_it_exits() {
    let s = Scenario::new("stay");
    let comp = compositor();
    let first = s.wait_spawn(1);
    kill(first.pid);
    let second = s.wait_spawn(2);
    assert_eq!(second.args, first.args, "the restarted satellite got different arguments");
    let inodes = |s: &Spawn| -> Vec<String> { s.listen_fds().iter().map(|fd| s.fds[fd].clone()).collect() };
    assert_eq!(inodes(&second), inodes(&first), "the restarted satellite got different sockets");
    assert!(lock_file(first.number()).exists() && socket_file(first.number()).exists());
    kill(second.pid);
    let third = s.wait_spawn(3);
    assert_eq!(third.number(), first.number());
    comp.alive_and_serving();
    drop(comp);
    until("the satellite is gone after shutdown", Duration::from_secs(2), || !third.alive());
    assert!(!lock_file(first.number()).exists() && !socket_file(first.number()).exists());
}

#[test]
fn satellite_that_keeps_failing_is_given_up_and_its_display_withdrawn() {
    let s = Scenario::new("exit");
    let comp = compositor();
    let first = s.wait_spawn(1);
    let n = first.number();
    until("three quick failures", Duration::from_secs(5), || s.spawns() >= 3);
    until("the display is withdrawn", Duration::from_secs(5), || !lock_file(n).exists() && !socket_file(n).exists());
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(s.spawns(), 3, "xwayland-satellite was restarted after giving up");
    comp.alive_and_serving();
}

#[test]
fn two_quick_failures_then_a_stable_satellite_keeps_the_display() {
    let s = Scenario::new("exit");
    let comp = compositor();
    let first = s.wait_spawn(1);
    s.mode("stay");
    let _ = s.wait_spawn(2);
    std::thread::sleep(Duration::from_millis(200));
    let n = first.number();
    assert!(
        lock_file(n).exists() && socket_file(n).exists(),
        "the display was withdrawn after fewer than three failures"
    );
    comp.alive_and_serving();
}

#[test]
fn spawned_programs_see_the_x_display() {
    let s = Scenario::new("stay");
    let comp = Compositor::with(Options {
        xwayland: true,
        bindings: |b| {
            b.bind(0, wm::key::a, |_, cx| {
                cx.spawn(&["sh", "-c", "echo \"${DISPLAY-unset}\" > \"$GETAWAY_FAKE_XWAYLAND/child\""])
            });
        },
        ..Default::default()
    });
    let spawn = s.wait_spawn(1);
    comp.tap_key(KEY_A);
    let child = s.dir.join("child");
    until("the spawned program ran", Duration::from_secs(5), || {
        std::fs::read_to_string(&child).is_ok_and(|t| t.ends_with('\n'))
    });
    assert_eq!(std::fs::read_to_string(&child).unwrap().trim(), spawn.args[0], "DISPLAY was not exported to children");
    comp.alive_and_serving();
}

#[test]
fn concurrent_servers_claim_different_displays_and_skip_taken_ones() {
    let s = Scenario::new("stay");
    let first = compositor();
    let a = s.wait_spawn(1);
    let taken = a.number() + 1;
    let squatter = lock_file(taken);
    let ours = std::fs::OpenOptions::new().write(true).create_new(true).open(&squatter).is_ok();
    let second = compositor();
    let b = s.wait_spawn(2);
    assert_ne!(a.number(), b.number(), "two servers share an X display");
    if ours {
        assert_ne!(b.number(), taken, "a display with a foreign lock file was claimed");
        let _ = std::fs::remove_file(&squatter);
    }
    drop(second);
    assert!(
        lock_file(a.number()).exists() && socket_file(a.number()).exists(),
        "shutting down one server removed another's display"
    );
    assert!(!lock_file(b.number()).exists() && !socket_file(b.number()).exists());
    drop(first);
    assert!(!lock_file(a.number()).exists() && !socket_file(a.number()).exists());
}

#[test]
fn a_lock_file_of_a_process_that_is_gone_is_replaced() {
    let s = Scenario::new("stay");
    let first = compositor();
    let a = s.wait_spawn(1);
    let stale = a.number() + 1;
    let mut gone = std::process::Command::new(find("true")).spawn().unwrap();
    let pid = gone.id();
    gone.wait().unwrap();
    let ours = std::fs::write(lock_file(stale), format!("{pid:>10}\n")).is_ok();
    let second = compositor();
    let b = s.wait_spawn(2);
    if ours {
        assert_eq!(b.number(), stale, "the display of a dead server was not reclaimed");
        let lock = std::fs::read_to_string(lock_file(stale)).unwrap();
        assert_eq!(lock.trim().parse::<u32>().ok(), Some(std::process::id()), "the lock file names the new server");
    }
    drop(second);
    drop(first);
}
