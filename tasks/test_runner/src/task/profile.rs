//! The programs that the profile scenarios run, and what their profiles must hold.

use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::{Context as _, Result, ensure};
use bencher_output_protocol::pprof::test_reader::{Frame, Profile, Sample};

/// Defines a Dockerfile that builds a Rust program as the docs ask, with frame pointers, and runs `$cmd`
/// with it at `/bench`. The standard library comes built without them in its leaves, so
/// `memchr_aligned`, which is all of the work of `search_a` and `search_b`, has its caller only where the
/// unwind table puts it back. `search_b` is called 7 times as `search_a` is 3 times. `leaf` has a call
/// inlined into it.
///
/// Each of the 3 works for many of the sampler's periods at a time, so its samples stand for its time,
/// give or take 1 period. If they took turns within a period, chance would split the samples. The
/// program ends once it has used [`RUST_WORKS`].
macro_rules! rust {
    ($cmd:literal) => {
        concat!(
            r#"FROM rust:alpine AS build
COPY <<'EOF' /bench.rs
use std::hint::black_box;
unsafe extern "C" {
    /// The CPU time of this process, in microseconds.
    safe fn clock() -> std::ffi::c_long;
}
#[inline(always)]
fn mix(mut x: u64) -> u64 {
    x ^= x << 13;
    x ^= x >> 7;
    x ^ (x << 17)
}
#[inline(never)]
fn leaf(n: u64) -> u64 {
    let mut x = 88172645463325252 ^ n;
    for _ in 0..n {
        x = mix(x);
    }
    x
}
#[inline(never)]
fn search_a(text: &str) -> usize {
    let at = black_box(text).find('!').unwrap_or(1);
    black_box(at) + 3
}
#[inline(never)]
fn search_b(text: &str) -> usize {
    let at = black_box(text).find('!').unwrap_or(1);
    black_box(at) + 7
}
#[inline(never)]
fn middle(text: &str) -> usize {
    let mut found = 0;
    for _ in 0..300 {
        found ^= search_a(text);
    }
    for _ in 0..700 {
        found ^= search_b(text);
    }
    black_box(found) + black_box(leaf(10_000_000)) as usize
}
#[inline(never)]
fn outer() -> usize {
    let text = "a".repeat(1_000_000);
    let mut total = 0;
    let (mut worked, mut last) = (0, clock());
    while worked < 2_000_000 {
        total ^= middle(black_box(&text));
        let now = clock();
        worked += (now - last).min(200_000);
        last = now;
    }
    black_box(total)
}
fn main() {
    outer();
    println!("PROFILED_VM");
}
EOF
RUN rustc --edition 2024 -O -g -C force-frame-pointers=yes -o /bench /bench.rs
FROM busybox
COPY --from=build /bench /bench
CMD "#,
            $cmd
        )
    };
}

pub(super) const RUST: &str = rust!(r#"["/bench"]"#);
/// The CPU time that the Rust program uses, by its own account, in which a turn has no more than 200 ms.
///
/// While a guest stands still with its host, its clocks go on and its sampler does not. So a program whose
/// profile is held against its own account counts only so much of each turn. Else 1 such stall would end it
/// with next to no work done.
const RUST_WORKS: Duration = Duration::from_secs(2);

/// Defines a Dockerfile that builds 1 C program with frame pointers in the image `$from`, whose `leaf`,
/// called by `middle`, does all of its work, and runs `$run` with it at `/bench`. The program works until
/// it has used as many milliseconds of CPU time as its first argument says, or [`C_WORKS`], and deletes
/// itself first if it has a second one. With a third it only works for a moment. Built with `MEMORY` and
/// without any, it runs a copy of itself that is only in memory.
macro_rules! c {
    ($from:literal, $flags:literal, $run:literal) => {
        concat!(
            "FROM ",
            $from,
            r#"
COPY <<'EOF' /bench.c
#define _GNU_SOURCE
#include <fcntl.h>
#include <spawn.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <sys/sendfile.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
#define NOINLINE __attribute__((noinline))
/* The whole of a page. */
NOINLINE __attribute__((aligned(4096))) void patched(void) {
    __asm__ volatile(".rept 4096\nnop\n.endr");
}
NOINLINE unsigned long leaf(unsigned long n) {
    unsigned long x = 88172645463325252ul ^ n;
    for (unsigned long i = 0; i < n; i++) {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
    }
    return x;
}
NOINLINE unsigned long middle(unsigned long n) {
    volatile unsigned long kept = leaf(n);
    return kept + leaf(kept % n);
}
NOINLINE unsigned long deep(int depth, unsigned long n) {
    volatile unsigned long kept = depth ? deep(depth - 1, n) : leaf(n);
    return kept + 1;
}
NOINLINE unsigned long outer(long millis) {
    volatile unsigned long total = 0;
    clock_t worked = 0, last = clock();
    do {
#if defined(DEEP)
        total ^= deep(200, 20000);
#elif defined(MAPS)
        for (int i = 0; i < 1000; i++)
            munmap(mmap(0, 4096, PROT_READ | PROT_EXEC, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0), 4096);
#elif defined(SPAWNS)
        pid_t next;
        char *args[] = {"next", "0", "only", "work", 0};
        if (!posix_spawn(&next, "/next", 0, 0, args, environ))
            waitpid(next, 0, 0);
#endif
        total ^= middle(20000);
        clock_t now = clock(), turn = now - last;
        worked += turn < CLOCKS_PER_SEC / 100 ? turn : CLOCKS_PER_SEC / 100;
        last = now;
    } while (worked < millis * (CLOCKS_PER_SEC / 1000));
    return total;
}
int main(int argc, char **argv) {
#ifdef PATCHED
    if (mprotect(patched, 4096, PROT_READ | PROT_WRITE | PROT_EXEC))
        return 1;
#endif
#ifdef MEMORY
    if (argc == 1) {
        int self = open("/proc/self/exe", O_RDONLY), memory = memfd_create("bench", 0);
        while (sendfile(memory, self, 0, 1 << 20) > 0);
        char *args[] = {"bench", "1000", 0};
        fexecve(memory, args, environ);
        return 1;
    }
#endif
    if (argc > 3)
        return !middle(20000);
    if (argc > 2)
        unlink(argv[0]);
    outer(argc > 1 ? atol(argv[1]) : 1000);
    puts("PROFILED_VM");
    return 0;
}
EOF
RUN gcc -static -O2 -fno-omit-frame-pointer "#,
            $flags,
            r#" -o /bench /bench.c
FROM busybox
COPY --from=build /bench /bench
CMD ["sh", "-c", ""#,
            $run,
            r#""]"#
        )
    };
    ($flags:literal, $run:literal) => {
        c!("rust:alpine AS build", $flags, $run)
    };
}

/// Debian's compiler gives a static program no index of its unwind table.
pub(super) const C: &str = c!("rust:slim-bookworm AS build", "-g", "/bench");
/// The CPU time that the C program uses, by its own account, in which a turn has no more than 10 ms, unless
/// it is told another.
const C_WORKS: Duration = Duration::from_secs(1);
pub(super) const STRIPPED: &str = c!("-s", "/bench");
/// The program that runs is gone before init can look at its path.
pub(super) const DELETED: &str = c!("-g", "cp /bench /tmp/gone && /tmp/gone 1000 delete");
/// Has no file at any path, and no library, so the kernel's own code is the only other it maps.
pub(super) const MEMORY: &str = c!("-g -DMEMORY", "/bench");
/// Ends before init first drains the rings of its samples.
pub(super) const SHORT: &str = c!("-g", "/bench 50");
const SHORT_WORKS: Duration = Duration::from_millis(50);
/// Changes the protection of 1 page in the middle of its own code.
pub(super) const PATCHED: &str = c!("-g -DPATCHED", "/bench");
/// Calls itself deeper than the kernel follows.
pub(super) const DEEP: &str = c!("-g -DDEEP", "/bench");
/// Maps code far more often than a ring has room for between 2 drains.
pub(super) const MAPS: &str = c!("-g -DMAPS", "/bench");
/// Starts a copy of itself over and over, so a program has code wherever the one that started it does.
pub(super) const SPAWNS: &str = c!("-g -DSPAWNS", "cp /bench /next; /bench");
/// A script with the name of the program that it runs after some work of its own.
pub(super) const NAMESAKE: &str = c!(
    "-g",
    "mkdir /tools; printf '%s\\\\n' '#!/bin/sh' 'i=0; while [ $i -lt 20000 ]; do i=$((i+1)); done; exec /bench' > /tools/bench; chmod +x /tools/bench; /tools/bench"
);
/// Fails, but only where its profile is taken.
pub(super) const FAILED: &str = c!("-g", "/bench 100; [ ! -e /dev/vdd ] || exit 3");
/// Covers the kernel's files, and has the kernel run a program that is not there in the place of each
/// new one.
pub(super) const HIJACKED: &str = c!(
    "-g",
    "/bench; mkdir /mnt; mount -t binfmt_misc binfmt_misc /mnt; mount -t tmpfs tmpfs /proc; echo ':hijack:M::\\\\x7fELF::/nonexistent:' > /mnt/register && ! /bench 2> /dev/null"
);
/// Leaves a process that kills whatever else it finds, over and over.
pub(super) const KILLER: &str = c!(
    "-g",
    "(while :; do for p in /proc/[0-9]*; do p=${p#/proc/}; [ $p = $$ ] || [ $p -lt 2 ] || grep -q sh /proc/$p/comm 2>/dev/null || kill -9 $p 2>/dev/null; done; done) > /dev/null 2>&1 & sleep 0.1; cp /bench /tmp/sh; /tmp/sh"
);
/// Leaves the guest's memory full of files that no kill frees.
pub(super) const FULL: &str = c!(
    "-g",
    "/bench; mkdir /full; mount -t tmpfs -o size=100% tmpfs /full; dd if=/dev/zero of=/full/fill bs=1M count=$(awk '/MemAvailable/ {print int($2 / 1024) - 40}' /proc/meminfo) 2> /dev/null"
);

/// Images for remote jobs, which also print a result.
#[cfg(feature = "plus")]
pub(super) mod remote {
    pub(in crate::task) const RUST: &str = rust!(
        r#"["sh", "-c", "/bench > /dev/null && echo '{\"bench\": {\"latency\": {\"value\": 1.0}}}'"]"#
    );
    /// Works for long enough to do something to its runner or its server meanwhile.
    pub(in crate::task) const C: &str = c!(
        "-g",
        r#"/bench 4000 > /dev/null; echo '{\"bench\": {\"latency\": {\"value\": 1.0}}}'"#
    );
    pub(in crate::task) const STRIPPED: &str = c!(
        "-s",
        r#"/bench > /dev/null; echo '{\"bench\": {\"latency\": {\"value\": 1.0}}}'"#
    );
    /// Fails, but only where its profile is taken.
    pub(in crate::task) const FAILED: &str = c!(
        "-g",
        r#"/bench > /dev/null; echo '{\"bench\": {\"latency\": {\"value\": 1.0}}}'; [ ! -e /dev/vdd ] || exit 3"#
    );
    /// Fails before it does any work, but only where its profile is taken.
    pub(in crate::task) const FAILED_AT_ONCE: &str = r#"FROM busybox
CMD ["sh", "-c", "[ ! -e /dev/vdd ] || exit 3; echo '{\"bench\": {\"latency\": {\"value\": 1.0}}}'"]"#;
    /// Is killed by a signal, but only where its profile is taken.
    pub(in crate::task) const KILLED: &str = c!(
        "-g",
        r#"/bench > /dev/null; echo '{\"bench\": {\"latency\": {\"value\": 1.0}}}'; [ ! -e /dev/vdd ] || kill -KILL $$"#
    );
    /// Never ends, but only where its profile is taken.
    pub(in crate::task) const ENDLESS: &str = c!(
        "-g",
        r#"[ ! -e /dev/vdd ] || /bench 3600000; echo '{\"bench\": {\"latency\": {\"value\": 1.0}}}'"#
    );
    /// Fails if its job says so.
    pub(in crate::task) const FAILS_IF_ASKED: &str = c!(
        "-g",
        r#"/bench > /dev/null; [ -z $FAIL ] || exit 1; echo '{\"bench\": {\"latency\": {\"value\": 1.0}}}'"#
    );
    /// Fails if its job says so, and where its profile is taken.
    pub(in crate::task) const FAILS_IF_ASKED_AND_PROFILED: &str = c!(
        "-g",
        r#"/bench > /dev/null; [ -z $FAIL ] || exit 1; echo '{\"bench\": {\"latency\": {\"value\": 1.0}}}'; [ ! -e /dev/vdd ] || exit 3"#
    );
}

/// 3 programs that differ only in their names, which are as long, and have no build id. Each spends half
/// of its time in a function of its file, and half in a copy of it that it made while it ran. `first`
/// becomes `other` before init first drains the rings, so the file of `other` is by then where that of
/// `first` was. Both write a map file for their copies, at the same path. `quiet` writes none, but the
/// image has 1 for whatever pid it gets.
///
/// Each half of a turn works for many of the sampler's periods, so even the 1 turn that `first` makes has
/// samples of both. In turns shorter than a period, the sampler could hit the same half every time, and a
/// machine that stalls would leave too few of them.
pub(super) const CHAIN: &str = r#"FROM rust:alpine AS build
COPY <<'EOF' /chain.c
#define _GNU_SOURCE
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>
#define PAGE 4096
#define TEXT_OF(name) #name
#define TEXT(name) TEXT_OF(name)
/* Calls nothing, so it also works where it is copied to. */
__attribute__((noipa, aligned(PAGE))) unsigned long WORK(unsigned long n) {
    unsigned long x = 88172645463325252ul ^ n;
    for (unsigned long i = 0; i < n; i++) {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
    }
    return x;
}
int main(int argc, char **argv) {
    char *made = mmap(0, PAGE, PROT_READ | PROT_WRITE | PROT_EXEC, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    memcpy(made, (void *)WORK, PAGE);
    __builtin___clear_cache(made, made + PAGE);
    unsigned long (*copy)(unsigned long) = (void *)made;
    if (TEXT(MADE)[0] != 'q') {
        char path[32];
        snprintf(path, sizeof path, "/tmp/perf-%d.map", getpid());
        FILE *map = fopen(path, "w");
        fprintf(map, "%lx %x %s\n", (unsigned long)made, PAGE, TEXT(MADE));
        fclose(map);
    }
    volatile unsigned long total = 0;
    struct timespec start, now;
    clock_gettime(CLOCK_MONOTONIC, &start);
    do {
        total ^= WORK(10000000) + copy(10000000);
        clock_gettime(CLOCK_MONOTONIC, &now);
    } while ((now.tv_sec - start.tv_sec) * 1000 + (now.tv_nsec - start.tv_nsec) / 1000000 < atol(argv[1]));
    if (argc > 2)
        execv(argv[2], argv + 2);
    return argc > 2;
}
EOF
RUN for name in first other quiet; do gcc -static -O2 -fno-omit-frame-pointer -Wl,--build-id=none -DWORK=${name}_work -DMADE=${name}_made -o /$name /chain.c || exit 1; done
RUN for pid in $(seq 2 999); do echo "0 7fffffffffff image_made" > /tmp/perf-$pid.map; done
FROM busybox
COPY --from=build /first /other /quiet /
COPY --from=build /tmp /tmp
CMD ["sh", "-c", "/first 0 /other 400 && /quiet 200 && echo PROFILED_VM"]"#;

/// Repeats 1 turn of work for 2 seconds, `first` for the first 30% of it and `last` for the rest, by
/// the clock and not by an amount of work, so that 16 turns are the sampler's mean period,
/// 1000000000 / 997 ns, on a machine of any speed. A sampler that keeps to that period sees each turn
/// at the same place. The clock gives a step no more than 100 ms.
pub(super) const IN_STEP: &str = r#"FROM rust:alpine AS build
COPY <<'EOF' /bench.c
#include <stdio.h>
#include <time.h>
#define NOINLINE __attribute__((noinline))
#define TURN 62688.0625
NOINLINE unsigned long leaf(unsigned long x) {
    for (int i = 0; i < 1000; i++) {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
    }
    return x;
}
static double now(void) {
    static double last, worked;
    struct timespec time;
    clock_gettime(CLOCK_MONOTONIC, &time);
    double now = time.tv_sec * 1e9 + time.tv_nsec, step = now - last;
    worked += step < 1e8 ? step : 1e8;
    last = now;
    return worked;
}
NOINLINE unsigned long until(double end) {
    unsigned long x = 88172645463325252ul;
    do
        x = leaf(x);
    while (now() < end);
    return x;
}
NOINLINE unsigned long first(double end) {
    volatile unsigned long kept = until(end);
    return kept + 1;
}
NOINLINE unsigned long last(double end) {
    volatile unsigned long kept = until(end);
    return kept + 2;
}
int main(void) {
    volatile unsigned long total = 0;
    double start = now();
    for (int turn = 0; turn * TURN < 2e9; turn++) {
        total ^= first(start + (turn + 0.3) * TURN);
        total ^= last(start + (turn + 1) * TURN);
    }
    puts("PROFILED_VM");
    return 0;
}
EOF
RUN gcc -static -O2 -fno-omit-frame-pointer -g -o /bench /bench.c
FROM busybox
COPY --from=build /bench /bench
CMD ["/bench"]"#;
const IN_STEP_WORKS: Duration = Duration::from_secs(2);

/// Runs thousands of short processes, which fills the rings with everything but samples. Only about 1
/// sample in 20 is in the start of a program, so with fewer of them chance could leave too few to tell.
pub(super) const FORKS: &str = r#"FROM busybox
CMD ["sh", "-c", "i=0; while [ $i -lt 6000 ]; do /bin/true; i=$((i+1)); done; echo PROFILED_VM"]"#;

pub(super) const IDLE: &str = r#"FROM busybox
CMD ["sh", "-c", "sleep 2; echo PROFILED_VM"]"#;

/// Prints what a guest can see of how it was booted and of what init is doing.
pub(super) const SELF_REPORT: &str = r#"FROM busybox
CMD ["sh", "-c", "echo DRIVES=$(ls /sys/block | grep vd | tr '\n' ' '); echo ARGS=$(cat /proc/cmdline); echo CONFIG=$(tr -d ' \n' < /etc/bencher/config.json); echo THREADS=$(grep Threads /proc/1/status | tr -d '\t'); echo OPEN=$(ls /proc/1/fd | wc -l); echo EVENTS=$(ls -l /proc/1/fd | grep -c perf_event); echo CHILDREN=$(cat /proc/1/task/1/children | wc -w); echo PROFILED_VM"]"#;

/// Every stack of the hot leaf of the standard library holds its callers in order, the time is split
/// between them as the work is, and inlined calls and lines are there.
pub(super) fn assert_rust(profile: &Profile) -> Result<()> {
    let leaf = "core::slice::memchr::memchr_aligned";
    let mut in_leaf = 0;
    let mut of_a = 0;
    let mut of_b = 0;
    for sample in &profile.samples {
        let functions: Vec<_> = sample.frames.iter().map(outermost).collect();
        if functions.first() != Some(&leaf) {
            continue;
        }
        let time = time(sample)?;
        in_leaf += time;
        match functions.get(1..4) {
            Some(["bench::search_a", "bench::middle", "bench::outer"]) => of_a += time,
            Some(["bench::search_b", "bench::middle", "bench::outer"]) => of_b += time,
            _ => {},
        }
    }
    let busy = assert_worked(profile, RUST_WORKS)?;
    ensure!(2 * in_leaf > busy, "{in_leaf} of {busy} ns are in {leaf}");
    let whole = of_a + of_b;
    ensure!(
        100 * whole > 95 * in_leaf,
        "only {whole} of {in_leaf} ns in {leaf} have whole stacks"
    );
    ensure!(
        100 * of_b > 65 * whole && 100 * of_b < 75 * whole,
        "search_b has {of_b} of {whole} ns, not about 70%"
    );
    let inlined = profile.samples.iter().any(|sample| {
        let functions = sample.functions();
        functions
            .windows(3)
            .any(|calls| calls == ["bench::mix", "bench::leaf", "bench::middle"])
    });
    ensure!(inlined, "no inlined call is named");
    let lines = profile.samples.iter().flat_map(|sample| &sample.frames);
    let has_line = lines
        .flat_map(|frame| &frame.lines)
        .any(|(name, file, line)| name == "bench::middle" && file == "/bench.rs" && *line > 0);
    ensure!(has_line, "no line of the program is named");
    assert_whole(profile)
}

/// The CPU time that a sample stands for, in nanoseconds.
fn time(sample: &Sample) -> Result<i64> {
    sample.values.get(1).copied().context("a sample has a time")
}

/// The CPU time of the whole profile, in nanoseconds.
fn busy(profile: &Profile) -> Result<i64> {
    profile.samples.iter().map(time).sum()
}

/// The profile holds enough of the CPU time that its program `used`, by the program's own account. Gives
/// the CPU time of the whole profile.
///
/// The limit is far off, since a host that is busy with something else takes many short times from the
/// guest, which its program may count and its sampler does not.
fn assert_worked(profile: &Profile, used: Duration) -> Result<i64> {
    let busy = busy(profile)?;
    ensure!(
        4 * i128::from(busy) > i128::try_from(used.as_nanos())?,
        "only {busy} ns of a program that used {used:?}"
    );
    Ok(busy)
}

/// A program whose work keeps step with the sampler has the time of each of its parts all the same,
/// which chance moves by about 1%, and its own time as a whole, from samples that are not all the same
/// time apart.
pub(super) fn assert_in_step(profile: &Profile) -> Result<()> {
    let of = |part: &str| -> Result<i64> {
        profile
            .samples
            .iter()
            .filter(|sample| sample.functions().iter().any(|name| name == part))
            .map(time)
            .sum()
    };
    let last = of("last")?;
    let whole = of("first")? + last;
    let busy = assert_worked(profile, IN_STEP_WORKS)?;
    ensure!(
        2 * whole > busy,
        "only {whole} of {busy} ns are in the program's 2 parts"
    );
    ensure!(
        100 * last > 60 * whole && 100 * last < 80 * whole,
        "the last part has {last} of {whole} ns, not about 70%"
    );
    let duration = profile.duration;
    ensure!(
        100 * busy < 105 * duration,
        "{busy} ns of a program that ran for {duration} ns"
    );
    let samples: i64 = profile.leaves().values().sum();
    // About 80 periods share the time, so chance moves their mean by 3%.
    let each = busy.div_euclid(samples);
    ensure!(
        100 * each.abs_diff(profile.period) < 20 * profile.period.unsigned_abs(),
        "{samples} samples stand for {each} ns each, not about {} ns",
        profile.period
    );
    // The split alone can come out right with 1 period for the whole run, if that is not in step.
    let each: Vec<i64> = profile
        .samples
        .iter()
        .map(|sample| {
            let samples = *sample.values.first().context("a sample has a count")?;
            Ok(time(sample)?.div_euclid(samples))
        })
        .collect::<Result<_>>()?;
    let shortest = each.iter().min().context("a busy program has samples")?;
    let longest = each.iter().max().context("a busy program has samples")?;
    ensure!(
        2 * longest > 3 * shortest,
        "every sample stands for {shortest} to {longest} ns, so the sampler kept its period"
    );
    assert_whole(profile)
}

/// The function of a frame that every other 1 there is inlined into.
fn outermost(frame: &Frame) -> &str {
    frame
        .lines
        .last()
        .map_or("", |(function, ..)| function.as_str())
}

/// The samples that are in the C program's `leaf`, and those of them that have its callers in order.
fn in_leaf(profile: &Profile) -> Result<(i64, i64)> {
    let mut samples = 0;
    let mut whole = 0;
    for sample in &profile.samples {
        let functions = sample.functions();
        let Some(at) = functions.iter().position(|name| name == "leaf") else {
            continue;
        };
        let count = *sample.values.first().context("a sample has a count")?;
        samples += count;
        if functions.get(at + 1..at + 4) == Some(&["middle", "outer", "main"].map(str::to_owned)) {
            whole += count;
        }
    }
    ensure!(samples > 0, "no sample is in the leaf");
    Ok((samples, whole))
}

/// The C program's leaf does the work, and its callers are there.
pub(super) fn assert_c(profile: &Profile) -> Result<()> {
    assert_busy(profile, C_WORKS)
}

/// The same of a program that ends within 1 drain of the rings.
pub(super) fn assert_short(profile: &Profile) -> Result<()> {
    assert_busy(profile, SHORT_WORKS)
}

fn assert_busy(profile: &Profile, used: Duration) -> Result<()> {
    assert_worked(profile, used)?;
    let (samples, whole) = in_leaf(profile)?;
    let total: i64 = profile.leaves().values().sum();
    ensure!(2 * samples > total, "{samples} of {total} are in the leaf");
    ensure!(
        100 * whole > 98 * samples,
        "only {whole} of {samples} stacks of the leaf are whole"
    );
    let main = profile.mappings.first().map(|main| main.file.as_str());
    ensure!(
        main.is_some_and(|main| ["/bench", "/tmp/gone", "/memfd:bench (deleted)"].contains(&main)),
        "the first mapping is {main:?}, not the main program"
    );
    assert_whole(profile)
}

/// A stack that the kernel did not follow to its end says so, in itself and in the count.
pub(super) fn assert_deep(profile: &Profile) -> Result<()> {
    let mut deep = 0;
    for sample in &profile.samples {
        let functions = sample.functions();
        if functions.iter().any(|name| name == "deep") {
            let samples = *sample.values.first().context("a sample has a count")?;
            deep += samples;
            let outermost = functions.last().map_or("", String::as_str);
            ensure!(outermost != "deep", "{samples} stacks end in the middle");
        }
    }
    ensure!(deep > 100, "only {deep} samples of a deep stack");
    let cut = counted(profile, "cut_stacks")?;
    ensure!(2 * cut > deep, "{cut} of {deep} deep stacks count as cut");
    assert_whole(profile)
}

/// A full ring says how much it lost.
pub(super) fn assert_lost(profile: &Profile) -> Result<()> {
    let lost = counted(profile, "lost_samples")?;
    ensure!(lost > 0, "nothing is lost");
    assert_sound(profile)
}

/// A program without symbols keeps its addresses, under the build id or path that tells it.
pub(super) fn assert_stripped(profile: &Profile) -> Result<()> {
    assert_worked(profile, C_WORKS)?;
    let leaves = profile.leaves();
    let total: i64 = leaves.values().sum();
    let unnamed: i64 = leaves
        .iter()
        .filter(|(name, _samples)| name.starts_with("/bench+"))
        .map(|(_name, samples)| samples)
        .sum();
    ensure!(2 * unnamed > total, "{unnamed} of {total}: {leaves:?}");
    assert_whole(profile)
}

/// Names are there, whatever became of the lines.
pub(super) fn assert_named(profile: &Profile) -> Result<()> {
    let (samples, _whole) = in_leaf(profile)?;
    ensure!(samples > 100, "only {samples} samples are in the leaf");
    assert_whole(profile)
}

pub(super) fn assert_forks(profile: &Profile) -> Result<()> {
    ensure!(!profile.samples.is_empty(), "no sample of 6000 processes");
    ensure!(
        profile
            .samples
            .iter()
            .any(|sample| sample.labels == ["comm=true"]),
        "no sample is in a program that the shell ran"
    );
    assert_starting(profile, "comm=true")?;
    assert_whole(profile)
}

/// A program has no stack of the one that started it, although both have code at the same addresses.
pub(super) fn assert_spawns(profile: &Profile) -> Result<()> {
    assert_starting(profile, "comm=next")?;
    assert_whole(profile)
}

/// Each program has the names of its own file and its own map file, or else its addresses.
pub(super) fn assert_chain(profile: &Profile) -> Result<()> {
    let mut leaves: BTreeMap<(&str, String), i64> = BTreeMap::new();
    for sample in &profile.samples {
        let Some(program) = sample
            .labels
            .iter()
            .find_map(|label| label.strip_prefix("comm="))
            .filter(|program| ["first", "other", "quiet"].contains(program))
        else {
            continue;
        };
        let functions = sample.functions();
        let wrong = functions.iter().find(|name| {
            matches!(
                name.split_once('_'),
                Some((owner @ ("first" | "other" | "quiet" | "image"), "work" | "made"))
                    if owner != program
            )
        });
        ensure!(wrong.is_none(), "{program} has {wrong:?} of another");
        let leaf = functions.first().context("a sample has a frame")?;
        let leaf = leaf.split('+').next().unwrap_or_default().to_owned();
        *leaves.entry((program, leaf)).or_default() +=
            sample.values.first().context("a sample has a count")?;
    }
    for (program, leaf) in [
        ("first", "first_work"),
        ("first", "[anonymous]"),
        ("other", "other_work"),
        ("other", "other_made"),
        ("quiet", "quiet_work"),
        ("quiet", "[anonymous]"),
    ] {
        let samples = leaves.get(&(program, leaf.to_owned())).copied();
        ensure!(
            samples.is_some_and(|samples| samples >= 5),
            "{program} is seen in {leaf} {samples:?} times: {leaves:?}"
        );
    }
    assert_whole(profile)
}

/// The registers of a process that is starting a program are still those of the one before, so only
/// the kernel's frames are of the new one, whose label is `program`.
fn assert_starting(profile: &Profile, program: &str) -> Result<()> {
    let mut starting = 0;
    let mut stale = 0;
    let mut example = None;
    for sample in &profile.samples {
        let is_starting = |name: &String| name.ends_with("_sys_execve");
        if sample.labels != [program] || !sample.functions().iter().any(is_starting) {
            continue;
        }
        let samples = *sample.values.first().context("a sample has a count")?;
        starting += samples;
        if sample
            .frames
            .iter()
            .any(|frame| frame.mapping != "[kernel]")
        {
            stale += samples;
            example = Some(sample.functions());
        }
    }
    // Fewer could all be right by chance under a rule that is wrong.
    ensure!(
        starting >= 5,
        "only {starting} samples are in the start of {program}"
    );
    ensure!(
        stale == 0,
        "{stale} of {starting} samples in the start of {program} have the stack of another: {example:?}"
    );
    Ok(())
}

/// Waiting does not show, so a command that only waits has next to nothing to show.
pub(super) fn assert_idle(profile: &Profile) -> Result<()> {
    let total: i64 = profile.leaves().values().sum();
    ensure!(total < 100, "{total} samples of 2 idle seconds");
    assert_whole(profile)
}

/// A command that ends at once has a profile all the same, which often has no sample.
pub(super) fn assert_ended_at_once(profile: &Profile) -> Result<()> {
    let total: i64 = profile.leaves().values().sum();
    ensure!(total < 100, "{total} samples of a command with no work");
    assert_whole(profile)
}

/// A profile that lost nothing.
pub(super) fn assert_whole(profile: &Profile) -> Result<()> {
    let lost = counted(profile, "lost_samples")?;
    ensure!(lost == 0, "{lost} samples are lost");
    assert_sound(profile)
}

/// The profile says how its command ended.
pub(super) fn assert_exit_code(profile: &Profile, expected: i32) -> Result<()> {
    let exit_code = counted(profile, "exit_code")?;
    ensure!(
        exit_code == i64::from(expected),
        "the profile says {exit_code}, not {expected}"
    );
    Ok(())
}

/// The count that a comment of the profile gives for `name`.
fn counted(profile: &Profile, name: &str) -> Result<i64> {
    let count = profile
        .comments
        .iter()
        .find_map(|comment| comment.strip_prefix(name)?.strip_prefix(": "));
    count
        .with_context(|| format!("no {name} in {:?}", profile.comments))?
        .parse()
        .context("a count is a number")
}

/// What every profile has.
pub(super) fn assert_sound(profile: &Profile) -> Result<()> {
    let kinds: Vec<_> = profile
        .kinds
        .iter()
        .map(|(kind, unit)| (kind.as_str(), unit.as_str()))
        .collect();
    let cpu = ("cpu", "nanoseconds");
    ensure!(kinds == [("samples", "count"), cpu, cpu], "{kinds:?}");
    ensure!(profile.period == 1_003_009, "{}", profile.period);
    ensure!(profile.duration > 1_000_000, "{}", profile.duration);
    // Only init, and the kernel's own threads, never ran a program that the sampler saw.
    let init = profile.samples.iter().find(|sample| {
        sample.labels.is_empty()
            && sample
                .frames
                .iter()
                .any(|frame| frame.mapping != "[kernel]")
    });
    ensure!(init.is_none(), "init is in its own profile: {init:?}");
    Ok(())
}
