//! Host shells over the link: `sh`, or a stand-in for `login`, on a real PTY.

use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use agent::host_shell::{HANGUP_LIMIT, HostShell};
use agent::{process, pty};
use protocol::{AgentMsg, RpcError};
use serde_json::{Value, json};
use tokio::time::Instant;

mod common;
use common::{Frame, HubEnd, Log, shell_ctx, start_session, temp_dir, which};

const ID: u32 = 7;

/// `sh` running `script`. It has the tests' `PATH`, since the agent gives it
/// none, and an interactive one leaves no history file.
fn sh(script: &str) -> HostShell {
    let path = std::env::var("PATH").unwrap();
    let script = format!("export PATH='{path}' HISTFILE= HOME=/nonexistent; {script}");
    HostShell {
        program: which("sh"),
        args: vec!["-c".into(), script],
        user: "tester".into(),
    }
}

async fn start(shell: HostShell) -> HubEnd {
    let mut hub = start_session(shell_ctx(shell)).await;
    hub.send(
        json!({"type": "stream_open", "stream_id": ID, "kind": "host.shell",
        "args": {"cols": 100, "rows": 30}}),
    )
    .await;
    hub
}

async fn open(shell: HostShell) -> HubEnd {
    let mut hub = start(shell).await;
    let opened = Frame::Msg(AgentMsg::StreamOpened { stream_id: ID });
    assert_eq!(hub.next_stream().await, opened);
    hub
}

fn close() -> Value {
    json!({"type": "stream_close", "stream_id": ID})
}

fn resize(cols: u16, rows: u16) -> Value {
    json!({"type": "stream_resize", "stream_id": ID, "cols": cols, "rows": rows})
}

/// Take output, acknowledging it, until it has `text`.
async fn until(hub: &mut HubEnd, text: &str) -> String {
    let mut all = Vec::new();
    loop {
        match hub.next_stream().await {
            Frame::Data(ID, data) => {
                ack(hub, data.len()).await;
                all.extend(data);
            }
            other => panic!("{other:?} after {:?}", String::from_utf8_lossy(&all)),
        }
        let shown = String::from_utf8_lossy(&all);
        if shown.contains(text) {
            return shown.into_owned();
        }
    }
}

/// All output up to the `stream_close`, which must be a plain one.
async fn rest(hub: &mut HubEnd) -> String {
    let mut all = Vec::new();
    loop {
        match hub.next_stream().await {
            Frame::Data(ID, data) => {
                ack(hub, data.len()).await;
                all.extend(data);
            }
            Frame::Msg(msg) => {
                let end = AgentMsg::StreamClose {
                    stream_id: ID,
                    code: None,
                    error: None,
                };
                assert_eq!(msg, end);
                return String::from_utf8(all).unwrap();
            }
            other => panic!("{other:?}"),
        }
    }
}

async fn ack(hub: &mut HubEnd, bytes: usize) {
    hub.send(json!({"type": "stream_ack", "stream_id": ID, "bytes": bytes}))
        .await;
}

/// The word after `name` on a line of its own.
fn word<'a>(output: &'a str, name: &str) -> &'a str {
    output
        .lines()
        .find_map(|l| l.strip_prefix(name))
        .unwrap_or_else(|| panic!("no {name:?} in {output:?}"))
        .trim()
}

fn exists(pid: &str) -> bool {
    Path::new("/proc").join(pid).exists()
}

/// Wait until the process is gone. A zombie still has its `/proc` entry.
async fn gone(pid: &str) {
    let end = Instant::now() + Duration::from_secs(5);
    while exists(pid) {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"));
        assert!(Instant::now() < end, "still there: {stat:?}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Wait until a process that isn't ours to reap has ended: a zombie counts.
async fn ended(pid: &str) {
    for tries in 0.. {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        if stat.is_empty() || stat.contains(") Z ") {
            break;
        }
        assert!(tries < 500, "still there: {stat}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn kill(pid: &str) {
    unsafe { libc::kill(pid.parse().unwrap(), libc::SIGKILL) };
}

/// What tells this terminal from a later one with the same number.
fn terminal(tty: &str) -> Option<(i64, i64)> {
    let meta = std::fs::metadata(tty).ok()?;
    Some((meta.ctime(), meta.ctime_nsec()))
}

#[tokio::test]
async fn shell_has_a_terminal_of_the_right_size() {
    let mut hub = open(sh("tty; stty size")).await;
    let output = rest(&mut hub).await;
    assert!(output.starts_with("/dev/pts/"), "{output:?}");
    assert!(output.ends_with("\r\n30 100\r\n"), "{output:?}");
}

#[tokio::test]
async fn the_terminal_is_the_controlling_one() {
    // Not through a shell: bash takes the terminal itself if it has none.
    let mut hub = open(HostShell {
        program: which("cat"),
        args: vec!["/proc/self/stat".into()],
        user: "tester".into(),
    })
    .await;
    let stat = rest(&mut hub).await;
    let fields: Vec<&str> = stat.split(' ').collect();
    let (pid, group, session, tty, foreground) =
        (fields[0], fields[4], fields[5], fields[6], fields[7]);
    assert_eq!([group, session, foreground], [pid; 3], "{stat}");
    assert_ne!(tty, "0");
}

#[tokio::test]
async fn resize_reaches_the_shell() {
    let script = "trap 'stty size' WINCH; echo ready; while :; do sleep 0.05; done";
    let mut hub = open(sh(script)).await;
    until(&mut hub, "ready").await;
    hub.send(resize(77, 22)).await;
    until(&mut hub, "22 77\r\n").await;
}

#[tokio::test]
async fn ctrl_c_interrupts() {
    let mut hub = open(sh("exec sh -i")).await;
    // The quotes keep the echo of the line from counting as its output.
    hub.input(ID, b"echo sta''rted; sleep 100\r").await;
    until(&mut hub, "started").await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    hub.input(ID, b"\x03").await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    hub.input(ID, b"echo ba''ck\r").await;
    until(&mut hub, "back").await;
    hub.input(ID, b"exit\r").await;
    rest(&mut hub).await;
}

#[tokio::test]
async fn environment_is_clean() {
    // `:` keeps busybox's sh from becoming `tr`, which empties the open file.
    let mut hub = open(sh("tr '\\0' '\\n' < /proc/$$/environ; :")).await;
    assert_eq!(rest(&mut hub).await, "TERM=xterm-256color\r\n");
}

#[tokio::test]
async fn no_file_of_the_agent_is_open_in_the_shell() {
    // One that an exec doesn't close by itself.
    let file = std::ffi::CString::new("/dev/null").unwrap();
    let fd = unsafe { libc::open(file.as_ptr(), libc::O_RDONLY) };
    assert!(fd > 2);
    assert_eq!(unsafe { libc::fcntl(fd, libc::F_GETFD) }, 0);
    // No pipe: the shell has its ends open itself for a moment. With `:`, `ls`
    // isn't run in the shell's place, where it would list its own files.
    let mut hub = open(sh("ls -1 /proc/$$/fd; :")).await;
    assert_eq!(rest(&mut hub).await, "0\r\n1\r\n2\r\n");
    unsafe { libc::close(fd) };
}

#[tokio::test]
async fn signals_are_back_to_the_defaults() {
    unsafe {
        // Ignored signals and the mask outlive an exec.
        libc::signal(libc::SIGHUP, libc::SIG_IGN);
        libc::signal(libc::SIGUSR1, libc::SIG_IGN);
        libc::signal(libc::SIGRTMIN() + 1, libc::SIG_IGN);
        let mut set = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, libc::SIGUSR2);
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
    }
    // Not the shell's own: bash ignores one signal itself, until it runs something.
    let script = "exec sed -n '/^Sig[BI]/s/\t/ /p' /proc/self/status";
    let mut hub = open(sh(script)).await;
    assert_eq!(
        rest(&mut hub).await,
        "SigBlk: 0000000000000000\r\nSigIgn: 0000000000000000\r\n"
    );
}

#[tokio::test]
async fn closing_hangs_up_and_reaps() {
    for lost_link in [false, true] {
        for then in [
            "sleep 100",
            // Stuck in a write: nobody acknowledges.
            "yes",
            // Doesn't read what is typed.
            "stty raw; echo raw; sleep 100",
        ] {
            let mut hub = open(sh(&format!("echo pid $$; echo tty $(tty); {then}"))).await;
            let output = until(&mut hub, "tty /dev/pts/").await;
            let output = match output.ends_with('\n') {
                true => output,
                false => output.clone() + &until(&mut hub, "\n").await,
            };
            let (pid, tty) = (word(&output, "pid "), word(&output, "tty "));
            let before = terminal(tty);
            assert!(exists(pid) && before.is_some(), "{output:?}");
            if then.starts_with("stty") {
                for _ in 0..20 {
                    hub.input(ID, &[b'x'; 16 << 10]).await;
                }
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
            if lost_link {
                drop(hub);
                gone(pid).await;
            } else {
                hub.send(close()).await;
                gone(pid).await;
                drop(hub);
            }
            assert_ne!(terminal(tty), before, "{then}: the terminal is still there");
        }
    }
}

/// As under shadow's `login`, which NixOS has: it stays the leader of the
/// session, so the hangup goes to it and not to the shell.
#[tokio::test]
async fn closing_ends_a_shell_that_is_not_the_leader() {
    for then in ["", "; sleep 100", "; stty raw; sleep 100"] {
        let mut hub = open(sh("sh -i; exit 0")).await;
        let line = format!("echo pi''d $$ ''.{then}\r");
        hub.input(ID, line.as_bytes()).await;
        let output = until(&mut hub, " .\r\n").await;
        let start = output.rfind("pid ").unwrap() + 4;
        let pid = output[start..].split(' ').next().unwrap();
        assert!(exists(pid), "{output:?}");
        tokio::time::sleep(Duration::from_millis(100)).await;
        hub.send(close()).await;
        ended(pid).await;
    }
}

#[tokio::test]
async fn a_shell_has_time_to_end() {
    let file = temp_dir("bye").join("bye");
    let script = format!(
        "trap 'sleep 0.5; echo bye > {}; exit' HUP; echo pid $$; while :; do sleep 0.05; done",
        file.display()
    );
    let mut hub = open(sh(&script)).await;
    let output = until(&mut hub, "\n").await;
    hub.send(close()).await;
    gone(word(&output, "pid ")).await;
    assert_eq!(std::fs::read_to_string(file).unwrap(), "bye\n");
}

/// Close the stream of a shell that ignores the hangup.
async fn killed_after_the_limit(mut hub: HubEnd, pid: &str) {
    hub.send(close()).await;
    // What ends by itself needs real time for it.
    tokio::time::sleep(Duration::from_millis(300)).await;
    tokio::time::pause();
    tokio::time::sleep(HANGUP_LIMIT - Duration::from_secs(1)).await;
    assert!(exists(pid), "killed too early");
    tokio::time::sleep(Duration::from_secs(2)).await;
    tokio::time::resume();
    ended(pid).await;
}

#[tokio::test]
async fn a_shell_that_ignores_hangup_is_killed() {
    let script = "trap '' HUP; echo pid $$; while :; do sleep 0.05; done";
    let mut hub = open(sh(script)).await;
    let output = until(&mut hub, "\n").await;
    killed_after_the_limit(hub, word(&output, "pid ")).await;
}

/// The layout of shadow's `login`: it leads the session, dies of the hangup,
/// and its child is the shell. Here one that ignores the hangup, after `first`.
fn shadow(first: &str) -> HostShell {
    sh(&format!(
        "sh -c 'trap \"\" HUP; {first} echo pid $$; while :; do sleep 0.05; done'; exit 0"
    ))
}

/// Other tests run beside one that reads the log, and may log a line first.
#[test]
fn a_line_first_logged_by_another_thread_is_captured() {
    let line = || tracing::warn!("the line");
    let log = Log::start();
    std::thread::spawn(line).join().unwrap();
    line();
    assert_eq!(log.text().matches("the line").count(), 1);
}

#[tokio::test]
async fn a_shell_that_outlives_its_login_is_killed() {
    let log = Log::start();
    let mut hub = open(shadow("")).await;
    let output = until(&mut hub, "\n").await;
    let pid = word(&output, "pid ");
    killed_after_the_limit(hub, pid).await;
    let log = log.text();
    assert!(
        log.contains(&format!("killed process {pid}, 10 s after the hangup")),
        "{log}"
    );
    assert_eq!(log.matches("killed").count(), 1, "{log}");
}

/// Started by a shell, in a session of its own, as a `tmux` server.
#[test]
#[ignore = "the program of another test, not a test"]
fn daemon() {
    if std::env::var_os("TERM").is_none_or(|term| term != "daemon") {
        return;
    }
    assert!(unsafe { libc::setsid() } > 0);
    println!("\ndaemon {}", std::process::id());
    std::thread::sleep(Duration::from_secs(30));
    std::process::exit(0);
}

#[tokio::test]
async fn what_the_shell_left_running_survives() {
    let exe = std::env::current_exe().unwrap();
    let jobs = format!(
        "sleep 30 & echo job $!; TERM=daemon {} --ignored --exact daemon --nocapture & \
         sleep 0.5;",
        exe.display()
    );
    let mut hub = open(shadow(&jobs)).await;
    let mut output = until(&mut hub, "pid ").await;
    while !output.ends_with('\n') {
        output += &until(&mut hub, "").await;
    }
    killed_after_the_limit(hub, word(&output, "pid ")).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let (job, daemon) = (word(&output, "job "), word(&output, "daemon "));
    let alive = [exists(job), exists(daemon)];
    kill(job);
    kill(daemon);
    assert_eq!(alive, [true, true], "{output:?}");
}

/// `login` closes its PAM session after the shell has ended: a job left behind
/// must not be taken for the shell then.
#[tokio::test]
async fn a_job_survives_a_login_without_a_shell() {
    let mut hub = open(sh(
        "(trap '' HUP; sleep 30 & echo job $!); sleep 0.2; echo end; read -r line",
    ))
    .await;
    let output = until(&mut hub, "end\r\n").await;
    let job = word(&output, "job ");
    hub.send(close()).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    tokio::time::pause();
    tokio::time::sleep(HANGUP_LIMIT + Duration::from_secs(1)).await;
    tokio::time::resume();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let alive = exists(job);
    kill(job);
    assert!(alive, "{output:?}");
}

#[tokio::test]
async fn a_shell_forked_at_the_last_moment_is_found() {
    let shell = sh("sleep 30 & read -r line; sleep 30 & read -r line");
    let (pty, child) = pty::spawn(&shell.program, &shell.args, 80, 24).unwrap();
    let login = child.id().unwrap() as libc::pid_t;
    let session = pty.session().unwrap();
    assert_eq!(session, login);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let old = process::children(session, login).unwrap();
    assert_eq!(old.len(), 1);

    let since = process::now();
    assert!(
        process::born_since(session, login, since)
            .unwrap()
            .is_empty()
    );
    pty.write(b"\r").await.unwrap();
    let new = loop {
        let found = process::born_since(session, login, since).unwrap();
        if let Some((pid, _)) = found.first() {
            break *pid;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    assert_ne!(new, old[0].0);
    kill(&new.to_string());
    kill(&old[0].0.to_string());
}

/// The shell is gone, `login` still closes its PAM session, and a script that
/// ignores the hangup starts its next step: neither is the shell.
#[tokio::test]
async fn what_a_job_starts_at_the_last_moment_is_not_the_shell() {
    let job = "trap \"sleep 30 & echo step \\$!\" USR1; trap \"\" HUP; echo job $$; \
        while :; do sleep 0.05; done";
    let shell = sh(&format!("(sh -c '{job}' &); read -r line"));
    let (pty, child) = pty::spawn(&shell.program, &shell.args, 80, 24).unwrap();
    let login = child.id().unwrap() as libc::pid_t;
    let session = pty.session().unwrap();
    let mut output = String::new();
    let mut buf = [0; 100];
    while !output.ends_with('\n') {
        let n = pty.read(&mut buf).await.unwrap();
        output += str::from_utf8(&buf[..n]).unwrap();
    }
    let job = word(&output, "job ").to_owned();
    // The shell that started the job ends a moment after the job says its pid.
    while !process::children(session, login).unwrap().is_empty() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // Start times are in ticks of 10 ms: the job must be older than `since`.
    tokio::time::sleep(Duration::from_millis(50)).await;

    let since = process::now();
    unsafe { libc::kill(job.parse().unwrap(), libc::SIGUSR1) };
    while !(output.contains("step ") && output.ends_with('\n')) {
        let n = pty.read(&mut buf).await.unwrap();
        output += str::from_utf8(&buf[..n]).unwrap();
    }
    let step = word(&output, "step ");
    let found = process::born_since(session, login, since).unwrap();
    let found: Vec<_> = found.iter().map(|(pid, _)| *pid).collect();
    let alive = exists(step);
    kill(&job);
    kill(step);
    assert!(alive);
    assert!(found.is_empty(), "step {step}: {found:?}");
}

/// Its own process, so that no other test runs out of files. Run by the next test.
#[test]
#[ignore = "the program of another test, not a test"]
fn out_of_files() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let log = Log::start();
        let mut hub = open(shadow("")).await;
        let output = until(&mut hub, "\n").await;
        let pid = word(&output, "pid ");
        let mut limit: libc::rlimit = unsafe { std::mem::zeroed() };
        unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) };
        let none = libc::rlimit {
            rlim_cur: 3,
            ..limit
        };
        unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &none) };
        hub.send(close()).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        tokio::time::pause();
        tokio::time::sleep(HANGUP_LIMIT + Duration::from_secs(1)).await;
        tokio::time::resume();
        unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &limit) };
        let alive = exists(pid);
        kill(pid);
        let log = log.text();
        assert!(alive, "{log}");
        assert!(log.contains("cannot tell whether its shell ends"), "{log}");
        assert!(!log.contains("killed"), "{log}");
    });
}

#[test]
fn a_kill_that_did_not_happen_is_not_claimed() {
    let out = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "out_of_files"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stdout).contains("1 passed"));
}

#[tokio::test]
async fn a_failed_wait_is_no_clean_end() {
    let log = Log::start();
    let mut hub = open(sh("echo pid $$; read -r line")).await;
    let output = until(&mut hub, "\n").await;
    let pid = word(&output, "pid ").parse().unwrap();
    // Reap it before the agent, which shares this thread, so that its wait fails.
    unsafe {
        libc::kill(pid, libc::SIGKILL);
        assert_eq!(libc::waitpid(pid, std::ptr::null_mut(), 0), pid);
    }
    let end = loop {
        match hub.next_stream().await {
            Frame::Data(..) => {}
            Frame::Msg(AgentMsg::StreamClose { error, .. }) => break error,
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(end.expect("not a clean end").code, "shell_failed");
    let log = log.text();
    assert!(log.contains("ERROR"), "{log}");
    assert!(!log.contains("killed"), "{log}");
}

#[test]
fn an_aborted_shell_is_logged_as_closed() {
    let log = Log::start();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async { open(sh("sleep 100")).await });
    assert!(!log.text().contains("closed after"));
    // Drops the stream's task where it is, as a panic would.
    drop(runtime);
    let log = log.text();
    assert!(log.contains("host shell 7 opened for tester"), "{log}");
    assert!(log.contains("host shell 7 closed after 0 s"), "{log}");
}

#[tokio::test]
async fn a_dropped_shell_is_killed_and_reaped() {
    // As when its task panics.
    let shell = sh("trap '' HUP; while :; do sleep 0.05; done");
    let (pty, child) = pty::spawn(&shell.program, &shell.args, 80, 24).unwrap();
    let pid = child.id().unwrap().to_string();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(exists(&pid));
    drop((pty, child));
    gone(&pid).await;
}

#[tokio::test]
async fn large_output_arrives_whole() {
    let mut hub = open(sh("seq 1 200000")).await;
    let want: String = (1..=200_000).map(|n| format!("{n}\r\n")).collect();
    assert!(rest(&mut hub).await == want);
}

#[tokio::test]
async fn the_last_output_comes_before_the_close() {
    for _ in 0..50 {
        let mut hub = open(sh("seq 1 500")).await;
        assert!(rest(&mut hub).await.ends_with("\r\n500\r\n"));
    }
}

#[tokio::test]
async fn large_input_arrives_whole_and_a_resize_passes_it() {
    let script = "stty raw -echo; trap 'stty size; go=1' WINCH; echo ready; \
        while test -z \"$go\"; do sleep 0.05; done; head -c 300000 | cksum";
    let mut hub = open(sh(script)).await;
    until(&mut hub, "ready").await;
    let input: Vec<u8> = (0..300_000u32).map(|n| (n * 7 / 3) as u8).collect();
    for chunk in input.chunks(10_000) {
        hub.input(ID, chunk).await;
    }
    // Nothing is read yet, so most of the input waits.
    tokio::time::sleep(Duration::from_millis(200)).await;
    hub.send(resize(77, 22)).await;
    let output = until(&mut hub, "22 77").await + &rest(&mut hub).await;

    let file = temp_dir("input").join("input");
    std::fs::write(&file, &input).unwrap();
    let want = Command::new("cksum")
        .stdin(std::fs::File::open(&file).unwrap())
        .output()
        .unwrap();
    let want = String::from_utf8(want.stdout).unwrap();
    assert!(output.trim().ends_with(want.trim()), "{output:?}, {want:?}");
}

#[tokio::test]
async fn a_background_process_does_not_keep_the_stream_open() {
    for background in ["sleep 30", "yes"] {
        let script = format!("(trap '' HUP; exec {background}) & sleep 0.2; echo pid $!; echo bye");
        let mut hub = open(sh(&script)).await;
        let since = Instant::now();
        let output = rest(&mut hub).await;
        assert!(since.elapsed() < Duration::from_secs(5), "{background}");
        assert!(
            output.contains("bye\r\n"),
            "{background}: the end is missing"
        );
        if background == "sleep 30" {
            let pid = word(&output, "pid ");
            assert!(exists(pid), "it should live on");
            Command::new("kill").arg(pid).status().unwrap();
        }
    }
}

/// A stand-in for util-linux's `login`, which needs root. Like that it
/// lets go of the terminal, so that for a moment nobody has it open, then
/// runs the shell in a session of its own and waits for it.
#[test]
#[ignore = "the program of other tests, not a test"]
fn fake_login() {
    // Only the agent gives it such a bare environment.
    if std::env::var_os("PATH").is_some() {
        return;
    }
    let tty = std::fs::read_link("/proc/self/fd/0").unwrap();
    unsafe {
        libc::signal(libc::SIGHUP, libc::SIG_IGN);
        libc::ioctl(0, libc::TIOCNOTTY);
        for fd in 0..3 {
            libc::close(fd);
        }
    }
    std::thread::sleep(Duration::from_millis(200));
    let open = || {
        std::fs::File::options()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOCTTY)
            .open(&tty)
            .unwrap()
    };
    let mut shell = Command::new("/bin/sh");
    shell
        .args(["-c", "echo pid $$; read -r line; trap '' HUP; echo $line; test $line = end || while :; do :; done"])
        .stdin(open())
        .stdout(open())
        .stderr(open());
    unsafe {
        shell.pre_exec(|| {
            libc::signal(libc::SIGHUP, libc::SIG_DFL);
            libc::setsid();
            match libc::ioctl(0, libc::TIOCSCTTY, 0) {
                0 => Ok(()),
                _ => Err(std::io::Error::last_os_error()),
            }
        });
    }
    let mut shell = shell.spawn().unwrap();
    shell.wait().unwrap();
    std::process::exit(0);
}

/// A `login` that hangs after its shell has ended, as in a PAM module.
#[test]
#[ignore = "the program of another test, not a test"]
fn hanging_login() {
    if std::env::var_os("PATH").is_some() {
        return;
    }
    println!("\npid {}", std::process::id());
    unsafe {
        libc::signal(libc::SIGHUP, libc::SIG_IGN);
        libc::ioctl(0, libc::TIOCNOTTY);
    }
    loop {
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// The function `name` of this file as the program.
fn login(name: &str) -> HostShell {
    let args = ["--ignored", "--exact", name, "--nocapture"];
    HostShell {
        program: std::env::current_exe().unwrap(),
        args: args.map(String::from).to_vec(),
        user: "tester".into(),
    }
}

#[tokio::test]
async fn login_may_let_go_of_the_terminal() {
    let mut hub = open(login("fake_login")).await;
    until(&mut hub, "pid ").await;
    hub.input(ID, b"end\r").await;
    assert!(rest(&mut hub).await.ends_with("end\r\nend\r\n"));
}

#[tokio::test]
async fn a_shell_under_login_that_ignores_hangup_is_killed() {
    let mut hub = open(login("fake_login")).await;
    let mut output = until(&mut hub, "pid ").await;
    hub.input(ID, b"go\r").await;
    output += &until(&mut hub, "go\r\ngo\r\n").await;
    killed_after_the_limit(hub, word(&output, "pid ")).await;
}

#[tokio::test]
async fn a_login_that_hangs_is_killed() {
    let mut hub = open(login("hanging_login")).await;
    let mut output = until(&mut hub, "pid ").await;
    while !output.ends_with('\n') {
        output += &until(&mut hub, "").await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    killed_after_the_limit(hub, word(&output, "pid ")).await;
}

async fn refused(shell: HostShell) -> RpcError {
    match start(shell).await.next_stream().await {
        Frame::Msg(AgentMsg::StreamClose {
            stream_id: ID,
            code: None,
            error: Some(error),
        }) => error,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_missing_program_is_an_error() {
    let error = refused(HostShell {
        program: "/nonexistent/login".into(),
        args: vec![],
        user: "tester".into(),
    })
    .await;
    assert_eq!(error.code, "shell_failed");
    assert!(error.message.contains("/nonexistent/login"), "{error:?}");
}

#[tokio::test]
async fn bad_args_are_refused() {
    let mut hub = start_session(shell_ctx(sh("true"))).await;
    hub.send(json!({"type": "stream_open", "stream_id": 1, "kind": "host.shell", "args": {}}))
        .await;
    match hub.next_stream().await {
        Frame::Msg(AgentMsg::StreamClose { error: Some(e), .. }) => assert_eq!(e.code, "bad_args"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn bad_shell_user_is_refused() {
    for user in ["root", "_x", "harumi-2", "a_b"] {
        let shell = HostShell::login("login".into(), user).unwrap();
        assert_eq!(shell.args, ["-f", user]);
        assert_eq!(shell.program, Path::new("login"));
    }
    for user in [
        "", "-p", "-", "Root", "2root", "root\n", "root ", "root x", "roo\0t", "röot", "a/b",
    ] {
        assert!(HostShell::login("login".into(), user).is_err(), "{user:?}");
    }
    // Before anything else, enrolled or not.
    let out = Command::new(env!("CARGO_BIN_EXE_incus-ui-agent"))
        .env_remove("RUST_LOG")
        .args(["run", "--shell-user=-h", "--state-dir"])
        .arg(temp_dir("empty"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("shell user"));
}
