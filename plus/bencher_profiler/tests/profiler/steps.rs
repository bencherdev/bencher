use std::io::Write as _;
use std::os::fd::AsRawFd as _;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

use bencher_output_protocol::pprof::test_reader::Profile;
use bencher_output_protocol::profile;
use bencher_output_protocol::stacks::{
    Caller, Frame, HeldFile, Map, Place, Program, ProgramFile, Stack, Stacks,
};
use object::{Object as _, ObjectSection as _, ObjectSymbol as _};

/// A leaf with a call inlined into it, under a function of its own.
const SOURCE: &str = "\
static inline __attribute__((always_inline)) unsigned long inlined(unsigned long x) {
    for (unsigned long i = 0; i < 1000; i++)
        x ^= x << 13;
    return x;
}
__attribute__((noinline)) unsigned long leaf(unsigned long x) {
    return inlined(x) + 1;
}
__attribute__((noinline)) unsigned long middle(unsigned long x) {
    return leaf(x) + leaf(x + 1);
}
void _start(void) {
    middle(1);
    for (;;)
        ;
}
";

fn build(path: &Path, flags: &[&str]) {
    let source = path.with_extension("c");
    std::fs::write(&source, SOURCE).unwrap();
    let built = Command::new("cc")
        .args([
            "-nostdlib",
            "-static",
            "-ffreestanding",
            "-fno-omit-frame-pointer",
            "-O2",
        ])
        .args(["-Wl,--build-id", "-Wl,--eh-frame-hdr"])
        .args(flags)
        .arg("-o")
        .args([path, &source])
        .status()
        .unwrap();
    assert!(built.success());
}

/// 1 sample whose leaf is in the middle of `leaf`, above `middle` and `_start` of the program at
/// `path`. The frame pointers have led only to `_start`, and `middle` is among the candidates.
fn sampled(path: &Path) -> Stacks {
    let data = std::fs::read(path).unwrap();
    let file = object::File::parse(data.as_slice()).unwrap();
    let text = file.section_by_name(".text").unwrap();
    let inside = |name: &str| {
        let symbol = file.symbols().find(|symbol| symbol.name() == Ok(name));
        // Stripped of its symbols, any place will do.
        symbol.map_or(text.address() + 8, |symbol| {
            symbol.address() + symbol.size().div_euclid(2)
        })
    };
    let (offset, _size) = text.file_range().unwrap();
    let frame = |address| Frame::File { map: 0, address };
    Stacks {
        period: 1_003_009,
        duration: 1_000_000,
        files: vec![ProgramFile {
            path: path.to_str().unwrap().to_owned(),
            build_id: hex::encode(file.build_id().unwrap().unwrap()),
            held: None,
        }],
        maps: vec![Map {
            start: text.address(),
            end: text.address() + text.size(),
            offset,
            file: 0,
        }],
        frames: vec![
            frame(inside("leaf")),
            frame(inside("_start")),
            frame(inside("middle")),
            frame(text.address()),
        ],
        programs: vec![Program {
            name: "bench".to_owned(),
            file: Some(0),
        }],
        stacks: vec![Stack {
            program: Some(0),
            samples: 5,
            time: 7_000_000,
            frames: vec![0, 1],
            callers: vec![
                Caller {
                    place: Place::Stack(4),
                    frame: 3,
                },
                Caller {
                    place: Place::Stack(0),
                    frame: 2,
                },
            ],
        }],
        ..Stacks::default()
    }
}

/// Every profile the helper gives for `stacks` within `time`, the newest last.
fn profiles(stacks: &Stacks, time: Duration) -> Vec<Profile> {
    let mut helper = Command::new(env!("CARGO_BIN_EXE_bencher-profiler"))
        .arg(time.as_millis().to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let stacks = serde_json::to_vec(stacks).unwrap();
    helper.stdin.take().unwrap().write_all(&stacks).unwrap();
    let output = helper.wait_with_output().unwrap();
    assert!(output.status.success());
    let mut received = output.stdout;
    let mut profiles = Vec::new();
    while let Some(profile) = profile::take_frame(&mut received).unwrap() {
        profiles.push(Profile::read(&profile).unwrap());
    }
    assert_eq!(received, [0u8; 0], "half a profile");
    profiles
}

fn functions(profile: &Profile) -> Vec<String> {
    let [sample] = profile.samples.as_slice() else {
        panic!("1 sample");
    };
    sample.functions()
}

const TIME: Duration = Duration::from_secs(30);

// Kills a step that is not written, a caller that is not put back before the first profile, names or
// lines that never come, and a candidate that leaves the guest.
#[cfg(target_arch = "x86_64")]
#[test]
fn each_step_gives_a_whole_profile_better_than_the_last() {
    let dir = tempfile::tempdir().unwrap();
    let program = dir.path().join("bench");
    build(&program, &["-g", "-fomit-frame-pointer"]);
    let stacks = sampled(&program);

    let profiles = profiles(&stacks, TIME);

    let [addresses, names, lines] = profiles.as_slice() else {
        panic!("3 profiles, not {}", profiles.len());
    };
    assert_eq!(addresses.samples[0].frames.len(), 3, "the caller is back");
    assert!(
        addresses.samples[0]
            .frames
            .iter()
            .all(|frame| frame.lines.is_empty())
    );
    assert_eq!(functions(names), ["leaf", "middle", "_start"]);
    assert_eq!(functions(lines), ["inlined", "leaf", "middle", "_start"]);
    let (_name, file, line) = &lines.samples[0].frames[0].lines[1];
    assert!(file.ends_with("/bench.c"), "{file}");
    assert_eq!(*line, 7);
    for profile in &profiles {
        assert_eq!(profile.addresses.len(), 3, "an unused candidate is in it");
        assert_eq!(profile.samples[0].values, [5, 7_000_000]);
    }
}

// Kills a file read by its path once the job has deleted it, though init holds it open.
#[test]
fn a_deleted_program_is_read_through_the_descriptor_that_init_holds() {
    let dir = tempfile::tempdir().unwrap();
    let program = dir.path().join("bench");
    build(&program, &["-g"]);
    let mut stacks = sampled(&program);
    let held = std::fs::File::open(&program).unwrap();
    nix::fcntl::fcntl(
        &held,
        nix::fcntl::FcntlArg::F_SETFD(nix::fcntl::FdFlag::empty()),
    )
    .unwrap();
    std::fs::remove_file(&program).unwrap();

    let unnamed = profiles(&stacks, TIME);
    stacks.files[0].held = Some(HeldFile {
        fd: held.as_raw_fd(),
        mapped: SystemTime::now(),
    });
    let named = profiles(&stacks, TIME);

    assert!(functions(unnamed.last().unwrap())[0].contains('+'));
    assert_eq!(functions(named.last().unwrap())[0], "inlined");
}

// Kills a profile that a stripped program breaks.
#[test]
fn a_stripped_program_keeps_its_addresses() {
    let dir = tempfile::tempdir().unwrap();
    let program = dir.path().join("bench");
    build(&program, &["-s"]);

    let profiles = profiles(&sampled(&program), TIME);

    assert_eq!(profiles.len(), 3);
    assert!(
        functions(&profiles[2])
            .iter()
            .all(|name| name.contains('+'))
    );
}

// Kills a helper that a file stops for good, that it takes down, or that loses the names of every
// other file with it.
#[test]
fn a_file_that_is_no_program_costs_only_its_own_names() {
    let dir = tempfile::tempdir().unwrap();
    let program = dir.path().join("bench");
    build(&program, &["-g"]);
    let pipe = dir.path().join("pipe");
    assert!(
        Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .unwrap()
            .success()
    );
    let garbage = dir.path().join("garbage");
    let head = std::fs::read(&program).unwrap()[..200].to_vec();
    std::fs::write(&garbage, [head, vec![0xff; 4096]].concat()).unwrap();
    let mut stacks = sampled(&program);
    for path in [&pipe, &garbage, &dir.path().join("missing"), dir.path()] {
        let file = u32::try_from(stacks.files.len()).unwrap();
        stacks.files.push(ProgramFile {
            path: path.to_str().unwrap().to_owned(),
            ..stacks.files[0].clone()
        });
        let map = u32::try_from(stacks.maps.len()).unwrap();
        stacks.maps.push(Map {
            file,
            ..stacks.maps[0]
        });
        let address = stacks.maps[0].start;
        stacks.frames.push(Frame::File { map, address });
        let frame = u32::try_from(stacks.frames.len() - 1).unwrap();
        stacks.stacks[0].frames.push(frame);
    }
    let started = Instant::now();

    let profiles = profiles(&stacks, TIME);

    let functions = functions(profiles.last().unwrap());
    assert_eq!(functions[0], "inlined");
    assert_eq!(
        functions.iter().filter(|name| name.contains('+')).count(),
        4
    );
    assert!(started.elapsed() < Duration::from_secs(10));
}

// Kills a reader that starts on the job's file before it is confined, or that the kernel kills only
// after init.
#[test]
fn a_reader_is_confined_before_it_reads_anything() {
    let mut reader = Command::new(env!("CARGO_BIN_EXE_bencher-profiler"))
        .args(["read", r#"{"memory":67108864,"time":4000}"#])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let read = |file: &str| {
        std::fs::read_to_string(format!("/proc/{}/{file}", reader.id())).unwrap_or_default()
    };
    // It waits for its task, which never comes.
    let started = Instant::now();
    while read("oom_score_adj").trim() != "1000" && started.elapsed() < TIME {
        std::thread::sleep(Duration::from_millis(5));
    }

    let limits = read("limits");
    for (name, limit) in [
        ("Max data size", "67108864"),
        ("Max cpu time", "5"),
        ("Max file size", "0"),
        ("Max core file size", "0"),
    ] {
        let line = limits.lines().find_map(|line| line.strip_prefix(name));
        let fields: Vec<_> = line.unwrap().split_whitespace().take(2).collect();
        assert_eq!(fields, [limit, limit], "{name}");
    }
    assert_eq!(read("oom_score_adj").trim(), "1000");
    reader.kill().unwrap();
    reader.wait().unwrap();
}

// Kills a reader that is stopped at the very time it stops by itself, so all it had found by then is
// lost. Each of these symbols covers each address, which takes far longer to go through than there
// is time.
#[test]
fn a_reader_that_runs_out_of_time_gives_what_it_found() {
    const SYMBOLS: &str = "
.globl _start
.type _start, @function
_start:
.rept 4096
nop
.endr
.size _start, 4096
.macro alias
.type alias\\@, @function
.set alias\\@, _start
.size alias\\@, 4096
.endm
.rept 500000
alias
.endr
";
    let dir = tempfile::tempdir().unwrap();
    let program = dir.path().join("bench");
    let source = dir.path().join("bench.s");
    std::fs::write(&source, SYMBOLS).unwrap();
    let built = Command::new("cc")
        .args(["-nostdlib", "-static", "-Wl,--build-id", "-o"])
        .args([&program, &source])
        .status();
    assert!(built.unwrap().success());
    let mut stacks = sampled(&program);
    let start = stacks.maps[0].start;
    stacks.frames = (start..start + 256)
        .map(|address| Frame::File { map: 0, address })
        .collect();
    stacks.stacks[0].frames = (0..256).collect();
    stacks.stacks[0].callers.clear();

    // A machine that stalls while the names are handed over loses some too, but not every time.
    let has_names = (0..3).any(|_try| {
        let profiles = profiles(&stacks, Duration::from_secs(3));
        let functions = functions(profiles.last().unwrap());
        assert_eq!(functions.len(), 256);
        functions.iter().all(|name| !name.contains('+'))
    });

    assert!(has_names);
}

// Kills a helper that is still at work once its time is up, which init then has to kill, and 1 that
// gives nothing when it has little time.
#[test]
fn a_helper_without_time_still_gives_the_addresses() {
    let dir = tempfile::tempdir().unwrap();
    let program = dir.path().join("bench");
    build(&program, &["-g"]);

    let profiles = profiles(&sampled(&program), Duration::ZERO);

    assert!(functions(profiles.first().unwrap())[0].contains('+'));
}
