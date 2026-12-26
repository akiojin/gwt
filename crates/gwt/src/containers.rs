//! The containers of one project's working folders: how they are, and starting,
//! stopping, restarting or making them again
//! (docker-devcontainer-ui FR-030 to FR-033).
//!
//! Read when a screen or the PM asks, never on a timer. A container is named
//! by its folder and its Compose service, not by its id, and only services
//! that gwt itself would start there can be changed.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
};

use gwt_docker::{ComposeContainer, ComposeServiceStatus};
use serde::{Deserialize, Serialize};

use crate::docker_launch::{docker_compose_files_for_launch, ComposeTarget};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContainerAction {
    Start,
    Stop,
    Restart,
    /// Makes the container again. Named volumes stay, what was changed inside
    /// the container itself does not.
    Recreate,
}

impl ContainerAction {
    pub fn name(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Restart => "restart",
            Self::Recreate => "recreate",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContainerChange {
    /// The working folder, as the list names it.
    pub folder: String,
    pub service: String,
    pub action: ContainerAction,
    /// How many agents the person was told would stop, once they agreed.
    /// `None` before they were asked.
    #[serde(default)]
    pub agreed_agents: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ContainerState {
    Running,
    Stopped,
    /// gwt is changing it right now.
    Working,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ContainerRow {
    pub folder: String,
    /// The branch checked out there, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    pub service: String,
    pub state: ContainerState,
    /// The agents that work in it and stop with it.
    pub agents: Vec<String>,
}

/// What an agent's seat says about where it runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerSeat {
    pub name: String,
    pub worktree: PathBuf,
    /// `None` when it is not known: then any service of the folder may be it.
    pub service: Option<String>,
}

impl ContainerSeat {
    fn works_in(&self, folder: &Path, service: &str) -> bool {
        same_place(&self.worktree) == folder
            && self.service.as_deref().is_none_or(|own| own == service)
    }
}

/// The answer to both requests: the list, and what became of a change.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ContainersReply {
    /// Whether gwt can use Compose in any folder of the project.
    pub uses_compose: bool,
    pub containers: Vec<ContainerRow>,
    /// Nothing was changed yet: the person has to agree to this one first.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confirm: Option<ContainerConfirm>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ContainerConfirm {
    pub folder: String,
    pub service: String,
    pub action: ContainerAction,
    pub agents: Vec<String>,
}

/// One working folder of the project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkFolder {
    pub path: PathBuf,
    pub branch: Option<String>,
}

/// Compose reports the folder as it was typed, which may be a link.
fn same_place(path: &Path) -> PathBuf {
    dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// The folders of the project where gwt can use Compose, with the folder
/// Compose knows each by.
fn compose_folders(folders: &[WorkFolder]) -> Vec<(PathBuf, &WorkFolder)> {
    folders
        .iter()
        .filter_map(|folder| {
            let files = gwt_docker::detect_docker_files(&folder.path);
            let first = docker_compose_files_for_launch(&folder.path, &files)
                .ok()?
                .into_iter()
                .next()?;
            Some((same_place(first.parent()?), folder))
        })
        .collect()
}

/// Containers gwt is changing. A second change waits for nothing: it is
/// refused, so two presses never run against each other.
static CHANGING: Mutex<Option<HashSet<(PathBuf, String)>>> = Mutex::new(None);

struct Changing((PathBuf, String));

impl Changing {
    fn begin(folder: &Path, service: &str) -> Option<Self> {
        let key = (folder.to_path_buf(), service.to_string());
        let mut changing = CHANGING.lock().unwrap_or_else(PoisonError::into_inner);
        // Built only when it is new: dropping one takes the lock again.
        changing
            .get_or_insert_default()
            .insert(key.clone())
            .then(|| Self(key))
    }

    fn is_running(folder: &Path, service: &str) -> bool {
        let changing = CHANGING.lock().unwrap_or_else(PoisonError::into_inner);
        changing
            .as_ref()
            .is_some_and(|all| all.contains(&(folder.to_path_buf(), service.to_string())))
    }
}

impl Drop for Changing {
    fn drop(&mut self) {
        let mut changing = CHANGING.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(all) = changing.as_mut() {
            all.remove(&self.0);
        }
    }
}

fn rows(
    composes: &[(PathBuf, &WorkFolder)],
    found: Vec<ComposeContainer>,
    seats: &[ContainerSeat],
) -> Vec<ContainerRow> {
    let mut rows: Vec<ContainerRow> = Vec::new();
    for container in found {
        let place = same_place(&container.working_dir);
        let Some((_, folder)) = composes.iter().find(|(compose, _)| *compose == place) else {
            continue;
        };
        let path = same_place(&folder.path);
        let running = container.status == ComposeServiceStatus::Running;
        let shown = folder.path.display().to_string();
        // A service can have several containers; one that runs is enough.
        if let Some(row) = rows
            .iter_mut()
            .find(|row| row.folder == shown && row.service == container.service)
        {
            if running && row.state == ContainerState::Stopped {
                row.state = ContainerState::Running;
            }
            continue;
        }
        rows.push(ContainerRow {
            state: if Changing::is_running(&path, &container.service) {
                ContainerState::Working
            } else if running {
                ContainerState::Running
            } else {
                ContainerState::Stopped
            },
            agents: agents_in(seats, &path, &container.service),
            folder: shown,
            branch: folder.branch.clone(),
            service: container.service,
        });
    }
    rows.sort_by(|left, right| (&left.folder, &left.service).cmp(&(&right.folder, &right.service)));
    rows
}

fn agents_in(seats: &[ContainerSeat], folder: &Path, service: &str) -> Vec<String> {
    seats
        .iter()
        .filter(|seat| seat.works_in(folder, service))
        .map(|seat| seat.name.clone())
        .collect()
}

/// The containers of the project. A project that uses no Compose starts no
/// command.
pub fn list(folders: &[WorkFolder], seats: &[ContainerSeat]) -> ContainersReply {
    let composes = compose_folders(folders);
    if composes.is_empty() {
        return ContainersReply::default();
    }
    match gwt_docker::list_compose_containers() {
        Ok(found) => ContainersReply {
            uses_compose: true,
            containers: rows(&composes, found, seats),
            ..ContainersReply::default()
        },
        Err(error) => ContainersReply {
            uses_compose: true,
            error: Some(format!("The containers could not be read. {error}")),
            ..ContainersReply::default()
        },
    }
}

/// Change one container and read the list again.
pub fn change(
    folders: &[WorkFolder],
    seats: &[ContainerSeat],
    change: &ContainerChange,
) -> ContainersReply {
    let outcome = apply(folders, seats, change);
    let mut reply = list(folders, seats);
    match outcome {
        Ok(None) => {}
        Ok(Some(confirm)) => reply.confirm = Some(confirm),
        Err(error) => reply.error = Some(error),
    }
    reply
}

fn apply(
    folders: &[WorkFolder],
    seats: &[ContainerSeat],
    change: &ContainerChange,
) -> Result<Option<ContainerConfirm>, String> {
    // Only a folder of this project, never a path the caller made up.
    let folder = folders
        .iter()
        .find(|folder| folder.path.display().to_string() == change.folder)
        .ok_or("This folder is not part of the project. Read the list again.")?;
    let target = ComposeTarget::resolve(&folder.path, &change.service)?;
    let place = same_place(&folder.path);
    let agents = agents_in(seats, &place, &change.service);
    let asks = match change.action {
        ContainerAction::Start => false,
        ContainerAction::Stop | ContainerAction::Restart => !agents.is_empty(),
        ContainerAction::Recreate => true,
    };
    // An agent that came after the person agreed was not agreed to.
    if asks
        && change
            .agreed_agents
            .is_none_or(|agreed| agents.len() > agreed)
    {
        return Ok(Some(ContainerConfirm {
            folder: change.folder.clone(),
            service: change.service.clone(),
            action: change.action,
            agents,
        }));
    }
    let _changing = Changing::begin(&place, &change.service)
        .ok_or("gwt is already changing this container. Wait until it is done.")?;
    target.run(change.action).map(|()| None)
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMPOSE: &str =
        "services:\n  app:\n    image: app\n    working_dir: /app\n  db:\n    image: db\n";

    struct Fixture {
        _dir: tempfile::TempDir,
        root: PathBuf,
        folder: WorkFolder,
        _docker: gwt_core::test_support::ScopedEnvOverride,
    }

    /// A project with a Compose file and a `docker` that answers `ps` with one
    /// line for each given service, and records every other call.
    #[cfg(unix)]
    fn fixture(containers: &[(&str, &str)]) -> Fixture {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("work");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("docker-compose.yml"), COMPOSE).unwrap();
        let mut lines = String::from("/somewhere/else\tapp\trunning\n");
        for (service, state) in containers {
            lines.push_str(&format!("{}\t{service}\t{state}\n", root.display()));
        }
        std::fs::write(dir.path().join("ps"), lines).unwrap();
        let docker = dir.path().join("docker");
        std::fs::write(
            &docker,
            format!(
                "#!/bin/sh\ncd '{}'\nif [ \"$1\" = ps ]; then cat ps; exit 0; fi\nfor last; do :; done\necho \"$*\" >> calls\ncase \"$*\" in *' config '*) exit 1;; esac\n[ -f fail ] && {{ cat fail >&2; exit 1; }}\nexit 0\n",
                dir.path().display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&docker, std::fs::Permissions::from_mode(0o755)).unwrap();
        Fixture {
            _docker: gwt_core::test_support::ScopedEnvOverride::set("GWT_DOCKER_BIN", &docker),
            folder: WorkFolder {
                path: root.clone(),
                branch: Some("work/one".into()),
            },
            root,
            _dir: dir,
        }
    }

    impl Fixture {
        fn seat(&self, service: Option<&str>) -> ContainerSeat {
            ContainerSeat {
                name: "Akane".into(),
                worktree: self.root.clone(),
                service: service.map(str::to_owned),
            }
        }

        fn change(&self, action: ContainerAction, agreed_agents: Option<usize>) -> ContainerChange {
            ContainerChange {
                folder: self.root.display().to_string(),
                service: "app".into(),
                action,
                agreed_agents,
            }
        }

        fn run(&self, seats: &[ContainerSeat], request: &ContainerChange) -> ContainersReply {
            change(std::slice::from_ref(&self.folder), seats, request)
        }

        fn calls(&self) -> String {
            std::fs::read_to_string(self._dir.path().join("calls")).unwrap_or_default()
        }
    }

    /// AC-031: only the containers of this project's folders, by service.
    #[cfg(unix)]
    #[test]
    fn the_list_holds_the_projects_own_containers_and_who_works_in_them() {
        let fixture = fixture(&[("db", "exited"), ("app", "running"), ("app", "exited")]);
        let reply = list(
            std::slice::from_ref(&fixture.folder),
            &[fixture.seat(Some("app"))],
        );
        assert_eq!(reply.error, None);
        let seen: Vec<_> = reply
            .containers
            .iter()
            .map(|row| (row.service.as_str(), row.state, row.agents.len()))
            .collect();
        assert_eq!(
            seen,
            [
                ("app", ContainerState::Running, 1),
                ("db", ContainerState::Stopped, 0)
            ]
        );
        assert_eq!(reply.containers[0].branch.as_deref(), Some("work/one"));
        assert_eq!(fixture.calls(), "", "reading changes nothing");
    }

    #[cfg(unix)]
    #[test]
    fn a_project_without_compose_asks_docker_nothing() {
        let fixture = fixture(&[("app", "running")]);
        std::fs::remove_file(fixture.root.join("docker-compose.yml")).unwrap();
        std::fs::remove_file(fixture._dir.path().join("docker")).unwrap();
        assert_eq!(
            list(std::slice::from_ref(&fixture.folder), &[]),
            ContainersReply::default()
        );
    }

    /// AC-032: a stop or a restart asks only when it stops an agent.
    #[cfg(unix)]
    #[test]
    fn stopping_asks_first_when_an_agent_works_inside() {
        let fixture = fixture(&[("app", "running")]);
        let stop = fixture.change(ContainerAction::Stop, None);
        let reply = fixture.run(&[fixture.seat(None)], &stop);
        assert_eq!(reply.confirm.unwrap().agents, ["Akane"]);
        assert_eq!(fixture.calls(), "", "nothing runs before the answer");

        // One agent was agreed to, two are there now.
        let agreed = fixture.change(ContainerAction::Stop, Some(1));
        let two = [fixture.seat(None), fixture.seat(Some("app"))];
        assert_eq!(fixture.run(&two, &agreed).confirm.unwrap().agents.len(), 2);
        assert_eq!(fixture.calls(), "");

        assert_eq!(fixture.run(&two[..1], &agreed).confirm, None);
        assert!(fixture.calls().trim_end().ends_with("stop app"));

        // An agent in another service does not stop with this one.
        let reply = fixture.run(&[fixture.seat(Some("db"))], &stop);
        assert_eq!((reply.confirm, reply.error), (None, None));
    }

    /// AC-033: making it again always asks, and never touches the volumes.
    #[cfg(unix)]
    #[test]
    fn making_a_container_again_always_asks_and_keeps_volumes() {
        let fixture = fixture(&[("app", "running")]);
        let reply = fixture.run(&[], &fixture.change(ContainerAction::Recreate, None));
        assert_eq!(reply.confirm.unwrap().agents, Vec::<String>::new());
        assert_eq!(fixture.calls(), "");

        let reply = fixture.run(&[], &fixture.change(ContainerAction::Recreate, Some(0)));
        assert_eq!((reply.confirm, reply.error), (None, None));
        let calls = fixture.calls();
        assert!(calls.contains("up -d --force-recreate app"), "{calls}");
        for lost in ["down", "--volumes", " -v", " -V", "--build", " rm "] {
            assert!(!calls.contains(lost), "{lost}: {calls}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn only_a_service_of_a_folder_of_the_project_can_be_changed() {
        let fixture = fixture(&[("app", "running")]);
        let mut request = fixture.change(ContainerAction::Stop, None);
        request.service = "--all".into();
        assert!(fixture.run(&[], &request).error.is_some());
        request.service = "app".into();
        request.folder = "/etc".into();
        assert!(fixture.run(&[], &request).error.is_some());
        assert_eq!(fixture.calls(), "");
    }

    /// AC-034: a failure says why, and the list still shows what is there.
    #[cfg(unix)]
    #[test]
    fn a_failure_is_said_and_a_second_change_waits() {
        let fixture = fixture(&[("app", "exited")]);
        std::fs::write(fixture._dir.path().join("fail"), "no space left").unwrap();
        let start = fixture.change(ContainerAction::Start, None);
        let reply = fixture.run(&[], &start);
        assert!(reply.error.unwrap().contains("no space left"));
        assert_eq!(reply.containers[0].state, ContainerState::Stopped);

        let place = same_place(&fixture.root);
        let changing = Changing::begin(&place, "app").unwrap();
        let reply = fixture.run(&[], &start);
        assert!(reply.error.unwrap().contains("already changing"));
        assert_eq!(reply.containers[0].state, ContainerState::Working);
        drop(changing);
        assert!(Changing::begin(&place, "app").is_some());
    }
}
