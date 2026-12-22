//! Detect authentication programs inside one verification command's tree.
//! Reclamation stays with the caller's existing process-group/Job ownership.

#[cfg(any(test, not(target_os = "macos")))]
use std::collections::BTreeSet;

#[cfg(not(target_os = "macos"))]
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

#[derive(Default)]
pub(crate) struct InteractiveProcessDetector {
    #[cfg(not(target_os = "macos"))]
    system: Option<System>,
    #[cfg(target_os = "macos")]
    root_birth: Option<(u32, (u64, u64))>,
}

#[cfg(any(test, not(target_os = "macos")))]
struct ProcessSample {
    pid: u32,
    parent: Option<u32>,
    process_name: String,
    executable_basename: Option<String>,
}

impl InteractiveProcessDetector {
    #[cfg(target_os = "macos")]
    pub(crate) fn detect(&mut self, root_pid: u32) -> Option<String> {
        macos::detect(root_pid, &mut self.root_birth)
            .unwrap_or_else(|error| Some(unavailable(root_pid, error)))
    }

    #[cfg(not(target_os = "macos"))]
    pub(crate) fn detect(&mut self, root_pid: u32) -> Option<String> {
        if self.system.is_none() {
            match System::new() {
                Ok(system) => self.system = Some(system),
                Err(error) => return Some(unavailable(root_pid, error)),
            }
        }
        let system = self.system.as_mut()?;
        system.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing()
                .without_tasks()
                // A shell can exec a helper without changing its PID.
                .with_exe(UpdateKind::Always),
        );
        let processes = system
            .processes()
            .values()
            .map(|process| ProcessSample {
                pid: process.pid().as_u32(),
                parent: process.parent().map(sysinfo::Pid::as_u32),
                process_name: process.name().to_string_lossy().into_owned(),
                executable_basename: process
                    .exe()
                    .and_then(std::path::Path::file_name)
                    .map(|name| name.to_string_lossy().into_owned()),
            })
            .collect::<Vec<_>>();
        detected_in_snapshot(root_pid, &processes)
    }
}

fn unavailable(root_pid: u32, error: impl std::fmt::Display) -> String {
    format!(
        "interactive authentication process observation unavailable: {error}; \
         reclaiming only owned command pid {root_pid}; repair the observation \
         environment and rerun verify.run."
    )
}

#[cfg(any(test, not(target_os = "macos")))]
fn detected_in_snapshot(root_pid: u32, processes: &[ProcessSample]) -> Option<String> {
    if !processes.iter().any(|process| process.pid == root_pid) {
        return None;
    }
    let mut owned = BTreeSet::from([root_pid]);
    loop {
        let previous = owned.len();
        for process in processes {
            if process.parent.is_some_and(|parent| owned.contains(&parent)) {
                owned.insert(process.pid);
            }
        }
        if owned.len() == previous {
            break;
        }
    }
    processes.iter().find_map(|process| {
        let pid = process.pid;
        if !owned.contains(&pid) {
            return None;
        }
        // A script keeps its process name while exe names the interpreter;
        // a long native helper name can instead be truncated by the OS.
        diagnosis(
            root_pid,
            pid,
            &process.process_name,
            process.executable_basename.as_deref(),
        )
    })
}

fn diagnosis(root_pid: u32, pid: u32, name: &str, executable: Option<&str>) -> Option<String> {
    let name = std::iter::once(name)
        .chain(executable)
        .find(|name| is_interactive_authentication_name(name))?;
    Some(format!(
        "interactive authentication process '{name}' (pid {pid}) detected inside owned \
         command pid {root_pid}; reclaiming only that command's workload. Fix the \
         authentication-requesting fixture or command and rerun verify.run."
    ))
}

fn is_interactive_authentication_name(name: &str) -> bool {
    let normalized = name.to_ascii_lowercase();
    let name = normalized.strip_suffix(".exe").unwrap_or(&normalized);
    matches!(
        name,
        "git-credential-manager" | "git-credential-manager-core" | "git-askpass" | "ssh-askpass"
    )
}

#[cfg(target_os = "macos")]
mod macos {
    use std::{collections::HashMap, io, mem, ptr};

    type Birth = (u64, u64);

    #[derive(Clone, Copy, PartialEq, Eq)]
    struct Identity {
        parent: u32,
        birth: Option<Birth>,
    }

    pub(super) fn bsd_info(pid: u32) -> io::Result<Option<libc::proc_bsdinfo>> {
        let pid = i32::try_from(pid).map_err(io::Error::other)?;
        // SAFETY: the kernel writes a plain proc_bsdinfo of the supplied exact size.
        let mut info: libc::proc_bsdinfo = unsafe { mem::zeroed() };
        let size = mem::size_of_val(&info) as i32;
        let result = unsafe {
            libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size)
        };
        if result == size {
            return Ok((info.pbi_status != libc::SZOMB).then_some(info));
        }
        let error = io::Error::last_os_error();
        if result == 0 && matches!(error.raw_os_error(), Some(libc::ESRCH | libc::ENOENT)) {
            return Ok(None);
        }
        if result > 0 {
            return Err(io::Error::other("incomplete process identity"));
        }
        Err(error)
    }

    fn identity(info: &libc::proc_bsdinfo) -> Identity {
        Identity {
            parent: info.pbi_ppid,
            birth: Some((info.pbi_start_tvsec, info.pbi_start_tvusec)),
        }
    }

    pub(super) fn child_pids(pid: u32, buffer: &mut Vec<i32>) -> io::Result<&[i32]> {
        loop {
            let bytes =
                i32::try_from(mem::size_of_val(buffer.as_slice())).map_err(io::Error::other)?;
            // libproc accepts a byte capacity and returns a PID count. The null
            // buffer sizing call would estimate the entire host process table.
            // SAFETY: the buffer holds exactly that number of initialized pid_t slots.
            let count = unsafe {
                *libc::__error() = 0;
                libc::proc_listchildpids(pid as i32, buffer.as_mut_ptr().cast(), bytes)
            };
            if count < 0 || (count == 0 && io::Error::last_os_error().raw_os_error() != Some(0)) {
                let error = io::Error::last_os_error();
                if matches!(error.raw_os_error(), Some(libc::ESRCH | libc::ENOENT)) {
                    return Ok(&[]);
                }
                return Err(error);
            }
            if (count as usize) < buffer.len() {
                return Ok(&buffer[..count as usize]);
            }
            buffer.resize(buffer.len() * 2, 0);
        }
    }

    // KERN_PROCARGS2 starts with argc followed by the executable's launch
    // path. Like sysinfo, preserve its basename (including symlink aliases)
    // and fall back to the kernel's executable path when it is unavailable.
    fn executable(pid: u32) -> io::Result<String> {
        let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid as i32];
        let mut length = 0;
        // SAFETY: first query the size, then give the same query that many writable bytes.
        unsafe {
            if libc::sysctl(
                mib.as_mut_ptr(),
                3,
                ptr::null_mut(),
                &mut length,
                ptr::null_mut(),
                0,
            ) == 0
                && length > mem::size_of::<i32>()
            {
                let mut bytes = vec![0; length];
                if libc::sysctl(
                    mib.as_mut_ptr(),
                    3,
                    bytes.as_mut_ptr().cast(),
                    &mut length,
                    ptr::null_mut(),
                    0,
                ) == 0
                {
                    if let Some(data) = bytes.get(mem::size_of::<i32>()..length) {
                        if let Some(end) = data.iter().position(|byte| *byte == 0) {
                            if let Some(basename) = data[..end]
                                .rsplit(|byte| *byte == b'/')
                                .next()
                                .filter(|name| !name.is_empty())
                            {
                                return Ok(String::from_utf8_lossy(basename).into_owned());
                            }
                        }
                    }
                }
            }
        }
        let mut path = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        // SAFETY: libproc receives this array's exact byte capacity.
        let count =
            unsafe { libc::proc_pidpath(pid as i32, path.as_mut_ptr().cast(), path.len() as u32) };
        if count <= 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(String::from_utf8_lossy(
            path[..count as usize]
                .rsplit(|byte| *byte == b'/')
                .next()
                .unwrap_or_default(),
        )
        .into_owned())
    }

    fn matches_identity(pid: u32, previous: Identity) -> io::Result<bool> {
        if previous.birth.is_some() {
            return Ok(bsd_info(pid)?.as_ref().map(identity) == Some(previous));
        }
        // A setuid descendant has no readable birth time. Recheck its edge
        // instead of trusting a stale PID when attributing a helper or error.
        Ok(child_pids(previous.parent, &mut vec![0; 16])?.contains(&(pid as i32)))
    }

    fn still_owned(mut pid: u32, root: u32, seen: &HashMap<u32, Identity>) -> io::Result<bool> {
        for _ in 0..seen.len() {
            let Some(previous) = seen.get(&pid) else {
                return Ok(false);
            };
            if !matches_identity(pid, *previous)? {
                return Ok(false);
            }
            if pid == root {
                return Ok(true);
            }
            pid = previous.parent;
        }
        Ok(false)
    }

    pub(super) fn detect(
        root: u32,
        root_birth: &mut Option<(u32, Birth)>,
    ) -> io::Result<Option<String>> {
        detect_with(root, root_birth, bsd_info)
    }

    pub(super) fn detect_with(
        root: u32,
        root_birth: &mut Option<(u32, Birth)>,
        read_info: impl Fn(u32) -> io::Result<Option<libc::proc_bsdinfo>>,
    ) -> io::Result<Option<String>> {
        let mut pending = vec![(root, None)];
        let mut seen = HashMap::new();
        let mut children = vec![0; 16];
        while let Some((pid, expected_parent)) = pending.pop() {
            if seen.contains_key(&pid) {
                continue;
            }
            let observation = (read_info(pid), expected_parent);
            let (process, raw_name) = match observation {
                (Ok(Some(ref info)), _) => {
                    let process = identity(info);
                    if expected_parent.is_some_and(|parent| parent != process.parent) {
                        continue;
                    }
                    if pid == root {
                        let birth = (info.pbi_start_tvsec, info.pbi_start_tvusec);
                        if root_birth
                            .is_some_and(|(old, previous)| old == root && previous != birth)
                        {
                            return Ok(None);
                        }
                        *root_birth = Some((root, birth));
                    }
                    let name = if info.pbi_name[0] != 0 {
                        &info.pbi_name[..]
                    } else {
                        &info.pbi_comm[..]
                    };
                    (process, name)
                }
                (Ok(None), _) => continue,
                // Only enumerated descendants can use name-only observation.
                // Require a readable executable and keep walking their children.
                (Err(error), Some(parent)) if error.raw_os_error() == Some(libc::EPERM) => (
                    Identity {
                        parent,
                        birth: None,
                    },
                    &[][..],
                ),
                (Err(error), _) => return Err(error),
            };
            seen.insert(pid, process);
            // SAFETY: c_char and u8 have identical size; the slice is bounded by the kernel field.
            let name = unsafe {
                std::slice::from_raw_parts(raw_name.as_ptr().cast::<u8>(), raw_name.len())
            };
            let name = name.split(|byte| *byte == 0).next().unwrap_or_default();
            let exe = match executable(pid) {
                Ok(exe) => exe,
                Err(_) if !matches_identity(pid, process)? => continue,
                Err(error) => return Err(error),
            };
            if let Some(diagnostic) =
                super::diagnosis(root, pid, &String::from_utf8_lossy(name), Some(&exe))
            {
                // A short-lived child or its parent may have exited and its PID
                // may have been recycled between enumeration and the name read.
                if still_owned(pid, root, &seen)? {
                    return Ok(Some(diagnostic));
                }
            }
            pending.extend(
                child_pids(pid, &mut children)?
                    .iter()
                    .filter(|child| **child > 0)
                    .map(|child| (*child as u32, Some(pid))),
            );
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_detector_accepts_a_live_setuid_descendant() {
        use std::{
            io::{BufRead, BufReader},
            process::Stdio,
        };

        // Keep the setuid child alive past its first output, without racing a short ps run.
        let mut owned = gwt_core::process::hidden_command("/bin/sh")
            .args([
                "-c",
                "/usr/bin/top -l 0 -s 60 & child=$!; read gate; kill \"$child\"; wait \"$child\"",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut output = BufReader::new(owned.stdout.take().unwrap());
        let ready = output.read_line(&mut String::new()).unwrap();
        let result = InteractiveProcessDetector::default().detect(owned.id());
        drop(owned.stdin.take());
        owned.wait().unwrap();
        assert!(ready > 0);
        assert_eq!(result, None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_detector_follows_only_owned_children_and_refreshes_names_after_exec() {
        use std::{
            io::{BufRead, BufReader, Write},
            os::unix::fs::symlink,
            process::Stdio,
        };

        let dir = tempfile::tempdir().unwrap();
        let helper = dir.path().join("git-askpass");
        // /bin/sh is a launcher that execs bash on macOS, losing the alias.
        symlink("/bin/bash", &helper).unwrap();
        let mut sibling = gwt_core::process::hidden_command(&helper)
            .args(["-c", "read gate"])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let mut owned = gwt_core::process::hidden_command("/bin/sh")
            .args([
                "-c",
                r#"
                echo ready
                read gate
                "$1" -c 'echo $$; read gate'
                echo gone
                read gate
                exec "$1" -c 'echo exec; read gate'
            "#,
                "owned",
            ])
            .arg(&helper)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let root = owned.id();
        let mut events = BufReader::new(owned.stdout.take().unwrap()).lines();
        let mut gate = owned.stdin.take().unwrap();
        let mut detector = InteractiveProcessDetector::default();
        assert_eq!(events.next().unwrap().unwrap(), "ready");
        assert!(detector.detect(root).is_none());
        writeln!(gate, "spawn").unwrap();
        let child: u32 = events.next().unwrap().unwrap().parse().unwrap();
        let mut slots = vec![0];
        assert_eq!(macos::child_pids(root, &mut slots).unwrap(), [child as i32]);
        assert!(slots.len() > 1, "a full child list must be retried");
        assert!(detector
            .detect(root)
            .unwrap()
            .contains(&format!("'git-askpass' (pid {child})")));
        // Even without BSD metadata the launch basename must still trigger
        // detection, and the parent must still list this child.
        let restricted = macos::detect_with(root, &mut detector.root_birth, |pid| {
            if pid == child {
                Err(std::io::Error::from_raw_os_error(libc::EPERM))
            } else {
                macos::bsd_info(pid)
            }
        })
        .unwrap();
        assert!(restricted
            .unwrap()
            .contains(&format!("'git-askpass' (pid {child})")));
        writeln!(gate, "exit").unwrap();
        assert_eq!(events.next().unwrap().unwrap(), "gone");
        assert!(detector.detect(root).is_none());
        writeln!(gate, "exec").unwrap();
        assert_eq!(events.next().unwrap().unwrap(), "exec");
        assert!(detector
            .detect(root)
            .unwrap()
            .contains(&format!("'git-askpass' (pid {root})")));
        detector.root_birth = Some((root, (0, 0)));
        assert!(
            detector.detect(root).is_none(),
            "a recycled root PID cannot own this tree"
        );
        assert!(sibling.try_wait().unwrap().is_none());
        writeln!(gate, "finish").unwrap();
        assert!(owned.wait().unwrap().success());
        writeln!(sibling.stdin.take().unwrap(), "finish").unwrap();
        assert!(sibling.wait().unwrap().success());
    }

    fn sample(pid: u32, parent: Option<u32>, name: &str) -> ProcessSample {
        ProcessSample {
            pid,
            parent,
            process_name: name.to_string(),
            executable_basename: Some(name.to_string()),
        }
    }

    #[test]
    fn interactive_authentication_detection_keeps_script_and_executable_names() {
        let mut script = sample(11, Some(10), "git-askpass");
        script.executable_basename = Some("sh".to_string());
        let processes = [sample(10, None, "cargo"), script];
        assert!(detected_in_snapshot(10, &processes)
            .unwrap()
            .contains("git-askpass"));

        // Linux can truncate the process name while exe retains the helper name.
        let mut executable = sample(11, Some(10), "git-credential-");
        executable.executable_basename = Some("git-credential-manager".to_string());
        let processes = [sample(10, None, "cargo"), executable];
        assert!(detected_in_snapshot(10, &processes)
            .unwrap()
            .contains("git-credential-manager"));
    }

    #[test]
    fn interactive_authentication_detection_is_scoped_to_the_owned_command() {
        let processes = vec![
            sample(10, None, "cargo"),
            sample(11, Some(10), "test-fixture"),
            sample(12, Some(11), "git-credential-manager.exe"),
            sample(20, None, "cargo"),
            sample(21, Some(20), "git-credential-cache"),
            sample(22, Some(20), "compiler"),
        ];
        let diagnostic = detected_in_snapshot(10, &processes).unwrap();
        assert!(diagnostic.contains("git-credential-manager.exe"));
        assert!(diagnostic.contains("pid 12"));
        assert!(diagnostic.contains("owned command pid 10"));
        assert!(diagnostic.contains("fixture or command"));
        assert!(diagnostic.contains("rerun verify.run"));
        assert!(detected_in_snapshot(20, &processes).is_none());
        assert!(detected_in_snapshot(99, &processes).is_none());
    }

    #[test]
    fn interactive_authentication_detection_uses_exact_executable_names() {
        for name in [
            "git-credential-manager",
            "GIT-CREDENTIAL-MANAGER.EXE",
            "git-credential-manager-core.exe",
            "git-askpass",
            "ssh-askpass.exe",
        ] {
            assert!(
                detected_in_snapshot(10, &[sample(10, None, name)]).is_some(),
                "{name}"
            );
        }
        for name in [
            "git",
            "git-credential-cache",
            "test-git-credential-manager",
            "cargo",
        ] {
            assert!(
                detected_in_snapshot(10, &[sample(10, None, name)]).is_none(),
                "{name}"
            );
        }
    }
}
