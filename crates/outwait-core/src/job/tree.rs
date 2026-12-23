//! The processes of a job
//! ([ADR 0011](https://github.com/brianporeilly/outwait/blob/main/docs/explanation/decisions/0011-a-job-ends-twice.md)):
//! the command's process group, the command's descendants and, on Linux, everything the
//! supervisor inherited as a child subreaper.

use std::collections::BTreeSet;
use std::io;

use rustix::process::{Pid, Signal};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Proc {
    pid: u32,
    ppid: u32,
    pgid: u32,
    /// Resident memory in bytes.
    rss: u64,
}

/// The live processes of the job whose command is (or was) `command`, sorted. `supervisor`
/// is its supervisor's pid while that is alive. Never includes the supervisor or the caller.
pub(crate) fn members(command: u32, supervisor: Option<u32>) -> io::Result<Vec<u32>> {
    // Only a subreaper's children are the job's; elsewhere the supervisor's only child is the
    // command (and, while listing, `ps`).
    let supervisor = supervisor.filter(|_| cfg!(target_os = "linux"));
    Ok(select(
        &snapshot()?,
        command,
        supervisor,
        std::process::id(),
    ))
}

/// The resident memory of the job's processes added up, in bytes; arguments as for [`members`].
pub(crate) fn resident(command: u32, supervisor: Option<u32>) -> io::Result<u64> {
    let supervisor = supervisor.filter(|_| cfg!(target_os = "linux"));
    let procs = snapshot()?;
    let members = select(&procs, command, supervisor, std::process::id());
    Ok(procs
        .iter()
        .filter(|p| members.binary_search(&p.pid).is_ok())
        .map(|p| p.rss)
        .sum())
}

fn select(procs: &[Proc], command: u32, supervisor: Option<u32>, me: u32) -> Vec<u32> {
    let mut members: BTreeSet<u32> = procs
        .iter()
        .filter(|p| p.pgid == command || p.pid == command)
        .map(|p| p.pid)
        .collect();
    let mut parents: Vec<u32> = members.iter().copied().collect();
    parents.push(command);
    parents.extend(supervisor);
    while let Some(parent) = parents.pop() {
        for child in procs.iter().filter(|p| p.ppid == parent) {
            if members.insert(child.pid) {
                parents.push(child.pid);
            }
        }
    }
    members.remove(&me);
    if let Some(supervisor) = supervisor {
        members.remove(&supervisor);
    }
    members.into_iter().collect()
}

/// The pids of all live processes. Not zombies, which have ended.
pub(crate) fn alive() -> io::Result<BTreeSet<u32>> {
    Ok(snapshot()?.into_iter().map(|p| p.pid).collect())
}

/// The caller, its parent, that one's parent, and so on.
pub(crate) fn ancestors() -> io::Result<BTreeSet<u32>> {
    let procs = snapshot()?;
    let mut found = BTreeSet::new();
    let mut next = Some(std::process::id());
    while let Some(pid) = next
        && found.insert(pid)
    {
        next = procs.iter().find(|p| p.pid == pid).map(|p| p.ppid);
    }
    Ok(found)
}

/// Identifies process `pid` among all that ever have this pid: when it started, as the system
/// reports it, which doesn't change with the clock. On Linux it begins with [`place`]. `None` if
/// there is no such process, or it can't be read.
#[cfg(target_os = "linux")]
pub(crate) fn identity(pid: u32) -> Option<String> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    Some(format!("{}/{}", place()?, parse_start(&stat)?))
}

/// Which boot and which process id namespace (container) this is. Pids from another one mean
/// nothing here.
#[cfg(target_os = "linux")]
pub(crate) fn place() -> Option<String> {
    let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    let namespace = std::fs::read_link("/proc/self/ns/pid").ok()?;
    Some(format!("{}/{}", boot.trim(), namespace.to_str()?))
}

/// The start time in `/proc/<pid>/stat`, in clock ticks since boot.
#[cfg_attr(
    all(not(target_os = "linux"), not(test)),
    expect(dead_code, reason = "Linux only")
)]
fn parse_start(stat: &str) -> Option<u64> {
    // Field 22; the first one after the command name is field 3.
    let (_, rest) = stat.rsplit_once(')')?;
    rest.split_ascii_whitespace().nth(19)?.parse().ok()
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn identity(pid: u32) -> Option<String> {
    let output = std::process::Command::new("ps")
        .args(["-o", "lstart=", "-p", &pid.to_string()])
        // The same text whatever the caller's language and time zone.
        .env("LC_ALL", "C")
        .env("TZ", "UTC")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    let start = String::from_utf8(output.stdout).ok()?.trim().to_owned();
    (!start.is_empty()).then_some(start)
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn place() -> Option<String> {
    None
}

/// Sends `signal` to the command's process group and to each of `pids`, ignoring processes
/// that are already gone.
pub(crate) fn signal(command: u32, pids: &[u32], signal: Signal) {
    let send = |pid: u32, group: bool| {
        let Some(pid) = i32::try_from(pid).ok().and_then(Pid::from_raw) else {
            return;
        };
        let result = if group {
            rustix::process::kill_process_group(pid, signal)
        } else {
            rustix::process::kill_process(pid, signal)
        };
        if let Err(error) = result
            && error != rustix::io::Errno::SRCH
        {
            tracing::warn!(%error, pid = pid.as_raw_pid(), "cannot signal");
        }
    };
    send(command, true);
    for &pid in pids {
        send(pid, false);
    }
}

/// Reaps processes the supervisor inherited as a subreaper, so they don't linger as zombies.
/// Call only after the command itself has been waited for.
pub(crate) fn reap_orphans() {
    // `waitid(P_ALL)`, not `waitpid(None)`: rustix passes `None` as pid 0, which only waits
    // for children in the supervisor's own process group, and orphans are in the command's.
    #[cfg(target_os = "linux")]
    {
        use rustix::process::{WaitId, WaitIdOptions, waitid};
        while let Ok(Some(_)) = waitid(WaitId::All, WaitIdOptions::EXITED | WaitIdOptions::NOHANG) {
        }
    }
}

/// Makes the calling process a child subreaper (Linux only; a no-op elsewhere).
pub(crate) fn become_subreaper() {
    #[cfg(target_os = "linux")]
    if let Err(error) = rustix::process::set_child_subreaper(Some(rustix::process::getpid())) {
        tracing::warn!(%error, "cannot become a child subreaper");
    }
}

#[cfg(target_os = "linux")]
fn snapshot() -> io::Result<Vec<Proc>> {
    let mut procs = Vec::new();
    for entry in std::fs::read_dir("/proc")? {
        let entry = entry?;
        if entry
            .file_name()
            .to_str()
            .is_none_or(|name| name.parse::<u32>().is_err())
        {
            continue;
        }
        // A process can exit between listing and reading.
        if let Ok(stat) = std::fs::read_to_string(entry.path().join("stat"))
            && let Some(proc) = parse_stat(&stat)
        {
            procs.push(proc);
        }
    }
    Ok(procs)
}

/// Parses `/proc/<pid>/stat`, skipping zombies. The command name can contain spaces and
/// parentheses, so fields are counted from the last `)`.
#[cfg_attr(
    all(not(target_os = "linux"), not(test)),
    expect(dead_code, reason = "Linux only")
)]
fn parse_stat(stat: &str) -> Option<Proc> {
    let (head, rest) = stat.rsplit_once(')')?;
    let pid = head.split_once(' ')?.0.trim().parse().ok()?;
    let mut fields = rest.split_ascii_whitespace();
    let state = fields.next()?;
    let parent = fields.next()?.parse().ok()?;
    let group = fields.next()?.parse().ok()?;
    // Field 24, in pages.
    let pages: u64 = fields.nth(18).and_then(|rss| rss.parse().ok()).unwrap_or(0);
    (state != "Z" && state != "X").then_some(Proc {
        pid,
        ppid: parent,
        pgid: group,
        rss: pages * rustix::param::page_size() as u64,
    })
}

#[cfg(not(target_os = "linux"))]
fn snapshot() -> io::Result<Vec<Proc>> {
    let output = std::process::Command::new("ps")
        .args(["-A", "-o", "pid=,ppid=,pgid=,rss=,stat="])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(format!("ps failed: {}", output.status)));
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(parse_ps_line)
        .collect())
}

/// Parses a `ps -o pid=,ppid=,pgid=,rss=,stat=` line, skipping zombies.
#[cfg_attr(
    all(target_os = "linux", not(test)),
    expect(dead_code, reason = "not Linux")
)]
fn parse_ps_line(line: &str) -> Option<Proc> {
    let mut fields = line.split_ascii_whitespace();
    let pid = fields.next()?.parse().ok()?;
    let parent = fields.next()?.parse().ok()?;
    let group = fields.next()?.parse().ok()?;
    // In KiB.
    let rss: u64 = fields.next()?.parse().ok()?;
    let state = fields.next()?;
    (!state.starts_with('Z')).then_some(Proc {
        pid,
        ppid: parent,
        pgid: group,
        rss: rss * 1024,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(pid: u32, parent: u32, group: u32) -> Proc {
        Proc {
            pid,
            ppid: parent,
            pgid: group,
            rss: 0,
        }
    }

    #[test]
    fn selects_the_group_descendants_and_inherited_processes() {
        let procs = [
            p(1, 0, 1),    // init
            p(10, 1, 10),  // supervisor
            p(20, 10, 20), // command
            p(21, 20, 20), // its child, same group
            p(22, 21, 22), // grandchild in its own group
            p(23, 1, 20),  // re-parented to init, still in the group
            p(24, 10, 24), // inherited by the subreaper after leaving the group
            p(25, 24, 25), // and its child
            p(30, 1, 30),  // unrelated
            p(31, 30, 30), // unrelated child
        ];
        assert_eq!(select(&procs, 20, Some(10), 99), [20, 21, 22, 23, 24, 25]);
        assert_eq!(select(&procs, 20, None, 99), [20, 21, 22, 23]);
        // The caller and the supervisor are never members.
        assert_eq!(select(&procs, 20, Some(10), 21), [20, 22, 23, 24, 25]);
    }

    #[test]
    fn selects_leftovers_after_the_command_is_gone() {
        let procs = [p(10, 1, 10), p(21, 10, 20), p(40, 10, 40)];
        assert_eq!(select(&procs, 20, Some(10), 99), [21, 40]);
        assert_eq!(select(&procs, 20, None, 99), [21]);
    }

    #[test]
    fn parses_proc_stat() {
        assert_eq!(
            parse_stat("123 (a b) c)) S 45 67 67 0 -1 4194560"),
            Some(p(123, 45, 67))
        );
        assert_eq!(parse_stat("123 (zombie) Z 45 67 67"), None);
        assert_eq!(parse_stat("garbage"), None);
    }

    #[test]
    fn parses_the_start_time_and_the_memory() {
        let stat = "7 (a b) c) S 1 7 7 0 -1 4194560 8 9 10 11 12 13 14 15 20 0 1 0 987654 23 24";
        assert_eq!(parse_start(stat), Some(987_654));
        let page = rustix::param::page_size() as u64;
        assert_eq!(parse_stat(stat).unwrap().rss, 24 * page);
        assert_eq!(parse_start("7 (x) S 1"), None);
    }

    #[test]
    fn identities_are_stable_and_need_a_process() {
        let me = std::process::id();
        assert!(identity(me).is_some());
        assert_eq!(identity(me), identity(me));
        assert_eq!(identity(u32::MAX), None);
        if let Some(place) = place() {
            assert!(identity(me).unwrap().starts_with(&place));
        }
    }

    #[test]
    fn parses_ps_lines() {
        let expected = Proc {
            rss: 8192,
            ..p(123, 45, 67)
        };
        assert_eq!(parse_ps_line("  123    45    67   8 Ss"), Some(expected));
        assert_eq!(parse_ps_line("123 45 67 0 Z+"), None);
        assert_eq!(parse_ps_line(""), None);
    }

    #[test]
    fn lists_this_process_tree() {
        use std::os::unix::process::CommandExt;

        let _children = crate::testing::own_children();
        let mut child = std::process::Command::new(outwait_testbin::path())
            .arg("sleep:60000")
            .process_group(0)
            .spawn()
            .unwrap();
        let members = members(child.id(), None).unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(members, [child.id()]);
    }
}
