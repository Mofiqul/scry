//! Ending a process together with everything it started: a terminal's shell with its jobs (also
//! the ones it moved to process groups of their own), a language server with the tools it runs.
//! Killing only the top process leaves those running, reparented to launchd.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

/// How long processes get to exit after SIGTERM before SIGKILL.
pub const GRACE: Duration = Duration::from_secs(1);

/// One running process, as listed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Process {
    pid: libc::pid_t,
    ppid: libc::pid_t,
    /// Its session (the session leader's pid).
    sid: libc::pid_t,
    /// When it started, so a pid reused before SIGKILL isn't hit.
    start: u64,
}

/// Ends `root` and every process it started: the members of its session when it leads one (a
/// terminal's shell: its jobs, even ones in other process groups) and the descendants of all of
/// them (ones that started sessions of their own). SIGTERM now; SIGKILL after [`GRACE`] for any
/// still running, on a thread of its own. Never signals this process.
pub fn kill_tree(root: libc::pid_t) {
    if root <= 1 {
        return;
    }
    let processes = list();
    let targets = tree(root, &processes);
    if targets.is_empty() {
        return;
    }
    for process in &targets {
        // SAFETY: kill has no memory preconditions; the pid was alive when listed.
        unsafe { libc::kill(process.pid, libc::SIGTERM) };
        // A stopped job (^Z) only acts on SIGTERM once continued.
        unsafe { libc::kill(process.pid, libc::SIGCONT) };
    }
    let _ = std::thread::Builder::new().name("scry-kill-tree".into()).spawn(move || {
        std::thread::sleep(GRACE);
        let now: HashMap<libc::pid_t, Process> = list().into_iter().map(|p| (p.pid, p)).collect();
        for process in targets {
            if now.get(&process.pid).is_some_and(|p| p.start == process.start) {
                // SAFETY: as above; the start time shows it's the same process.
                unsafe { libc::kill(process.pid, libc::SIGKILL) };
            }
        }
    });
}

/// `root`, its session's members if it leads one, and all their descendants, from `processes`.
fn tree(root: libc::pid_t, processes: &[Process]) -> Vec<Process> {
    let me = std::process::id() as libc::pid_t;
    let Some(top) = processes.iter().find(|p| p.pid == root) else { return Vec::new() };
    let mut chosen: HashSet<libc::pid_t> = HashSet::from([root]);
    if top.sid == root {
        chosen.extend(processes.iter().filter(|p| p.sid == root).map(|p| p.pid));
    }
    let mut children: HashMap<libc::pid_t, Vec<libc::pid_t>> = HashMap::new();
    for process in processes {
        children.entry(process.ppid).or_default().push(process.pid);
    }
    let mut queue: Vec<libc::pid_t> = chosen.iter().copied().collect();
    while let Some(pid) = queue.pop() {
        for &child in children.get(&pid).into_iter().flatten() {
            if chosen.insert(child) {
                queue.push(child);
            }
        }
    }
    chosen.remove(&me);
    processes.iter().filter(|p| chosen.contains(&p.pid)).copied().collect()
}

#[cfg(target_os = "macos")]
fn list() -> Vec<Process> {
    // SAFETY: a null buffer asks for the count.
    let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    if count <= 0 {
        return Vec::new();
    }
    let mut pids = vec![0 as libc::pid_t; count as usize + 64];
    let bytes = (pids.len() * std::mem::size_of::<libc::pid_t>()) as libc::c_int;
    // SAFETY: the buffer holds `bytes` bytes of pids.
    let found = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
    pids.truncate(found.max(0) as usize);
    pids.into_iter()
        .filter(|&pid| pid > 0)
        .filter_map(|pid| {
            // SAFETY: a zeroed plain-data struct, filled by proc_pidinfo up to its size.
            let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
            let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
            let written = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&mut info as *mut libc::proc_bsdinfo).cast(), size) };
            if written != size {
                return None;
            }
            // SAFETY: getsid has no memory preconditions.
            let sid = unsafe { libc::getsid(pid) };
            Some(Process { pid, ppid: info.pbi_ppid as libc::pid_t, sid, start: info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec })
        })
        .collect()
}

#[cfg(target_os = "linux")]
fn list() -> Vec<Process> {
    let Ok(entries) = std::fs::read_dir("/proc") else { return Vec::new() };
    entries
        .flatten()
        .filter_map(|entry| {
            let pid: libc::pid_t = entry.file_name().to_str()?.parse().ok()?;
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
            // After the command's closing paren: state ppid pgrp session … (starttime is field 22).
            let fields: Vec<&str> = stat[stat.rfind(')')? + 2..].split(' ').collect();
            Some(Process { pid, ppid: fields.get(1)?.parse().ok()?, sid: fields.get(3)?.parse().ok()?, start: fields.get(19)?.parse().ok()? })
        })
        .collect()
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn list() -> Vec<Process> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use std::time::Instant;

    fn p(pid: libc::pid_t, ppid: libc::pid_t, sid: libc::pid_t) -> Process {
        Process { pid, ppid, sid, start: 0 }
    }

    #[test]
    fn a_session_leader_takes_its_session_and_all_descendants() {
        let processes = [
            p(10, 1, 10),   // the shell, leading its session
            p(11, 10, 10),  // a job in its own process group
            p(12, 1, 10),   // a double-forked job, reparented, still in the session
            p(13, 11, 13),  // started a session of its own
            p(14, 13, 13),  // …and its child
            p(20, 1, 20),   // another terminal
            p(21, 20, 20),
        ];
        let mut pids: Vec<_> = tree(10, &processes).iter().map(|p| p.pid).collect();
        pids.sort();
        assert_eq!(pids, [10, 11, 12, 13, 14]);
    }

    #[test]
    fn a_process_that_leads_no_session_takes_only_its_descendants() {
        // A language server in its parent's session: the session's other members stay.
        let processes = [p(5, 1, 5), p(30, 5, 5), p(31, 30, 5), p(32, 5, 5)];
        let mut pids: Vec<_> = tree(30, &processes).iter().map(|p| p.pid).collect();
        pids.sort();
        assert_eq!(pids, [30, 31]);
    }

    /// A real shell whose job runs in a process group of its own (as job control does) and
    /// ignores SIGHUP and SIGTERM: killing the shell alone leaves it running; the tree takes
    /// it, with SIGKILL once the grace period is over.
    #[test]
    fn kills_a_shells_job_in_another_process_group() {
        use std::os::unix::process::CommandExt as _;
        let marker = format!("scry-kill-tree-{}", std::process::id());
        let mut shell = Command::new("/bin/sh")
            .args(["-c", &format!("set -m; /bin/sh -c 'trap \"\" HUP TERM; while :; do sleep 1; done' {marker} & wait")])
            .process_group(0)
            .spawn()
            .unwrap();
        let root = shell.id() as libc::pid_t;
        let job = |marker: &str| {
            let out = Command::new("pgrep").args(["-f", marker]).output().unwrap();
            String::from_utf8_lossy(&out.stdout).split_whitespace().filter_map(|p| p.parse::<libc::pid_t>().ok()).collect::<Vec<_>>()
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while job(&marker).is_empty() {
            assert!(Instant::now() < deadline, "the job never started");
            std::thread::sleep(Duration::from_millis(20));
        }
        kill_tree(root);
        let _ = shell.wait();
        let deadline = Instant::now() + GRACE + Duration::from_secs(3);
        while !job(&marker).is_empty() {
            assert!(Instant::now() < deadline, "the job outlived its shell: {:?}", job(&marker));
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}
