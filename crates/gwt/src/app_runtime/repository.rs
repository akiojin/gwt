//! The Branches screen of a project (SPEC #7007,
//! SPEC repository-browser-window).
//!
//! Git and the file system are read off the event loop, and the answers go to
//! the asking client only.

use gwt::repository_screen::{
    self, build_caches, BranchAgent, RepositoryReply, RepositoryRequest, RunningAgent,
};
use gwt::worktree::saved_work;

use super::*;
use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};

/// The last request of each client before it left the screen that measures.
/// What it asked for up to then ends (repository-browser-window FR-108).
static LEFT: Mutex<BTreeMap<ClientId, u64>> = Mutex::new(BTreeMap::new());

fn is_wanted(client_id: &ClientId, request_id: u64) -> bool {
    let left = LEFT.lock().unwrap_or_else(PoisonError::into_inner);
    left.get(client_id).is_none_or(|left| request_id > *left)
}

impl AppRuntime {
    pub(super) fn repository_events(
        &self,
        client_id: ClientId,
        context: &ProjectContext,
        request_id: u64,
        request: RepositoryRequest,
    ) -> Vec<OutboundEvent> {
        if request == RepositoryRequest::StopMeasuring {
            let mut left = LEFT.lock().unwrap_or_else(PoisonError::into_inner);
            left.insert(client_id, request_id);
            return Vec::new();
        }
        let project_root = context.project_root.clone();
        let running: Vec<RunningAgent> = self
            .active_agent_sessions
            .values()
            .filter(|session| session.tab_id == context.tab_id)
            .map(|session| RunningAgent {
                branch: session.branch_name.clone(),
                worktree: session.worktree_path.clone(),
                agent: BranchAgent {
                    window_id: session.window_id.clone(),
                    name: session.display_name.clone(),
                },
            })
            .collect();
        let proxy = self.proxy.for_project(context.clone());
        let event = move |client_id: &ClientId, reply| {
            OutboundEvent::reply(
                client_id,
                BackendEvent::Repository {
                    request_id,
                    reply: Box::new(reply),
                },
            )
        };
        let reply_client = client_id.clone();
        let measures = matches!(
            request,
            RepositoryRequest::MeasureFolder { .. } | RepositoryRequest::CheckBuildCache { .. }
        );
        let task = move || {
            let wanted = || is_wanted(&reply_client, request_id);
            answer(&project_root, &running, request, &wanted, |reply| {
                proxy.send(UserEvent::Dispatch(vec![event(&reply_client, reply)]));
            });
        };
        // gwt does not wait for a size when it ends.
        let spawn = if measures {
            self.blocking_tasks.try_spawn_reading(task)
        } else {
            self.blocking_tasks.try_spawn(task)
        };
        match spawn {
            Ok(()) => Vec::new(),
            Err(error) => vec![event(
                &client_id,
                RepositoryReply::Refused {
                    message: format!("The request could not start: {error}. Try again."),
                },
            )],
        }
    }
}

fn answer(
    project_root: &Path,
    running: &[RunningAgent],
    request: RepositoryRequest,
    wanted: &dyn Fn() -> bool,
    mut reply: impl FnMut(RepositoryReply),
) {
    let refused = |message| RepositoryReply::Refused { message };
    match request {
        RepositoryRequest::Load => reply(
            repository_screen::load(project_root, running)
                .map_or_else(refused, |view| RepositoryReply::View { view }),
        ),
        RepositoryRequest::CheckGithub => reply(
            repository_screen::check_github(project_root, running)
                .map_or_else(refused, |view| RepositoryReply::View { view }),
        ),
        RepositoryRequest::CheckCleanup { branches } => {
            let active = running
                .iter()
                .map(|running| running.branch.clone())
                .collect();
            let total = branches.len();
            for (offset, branch) in branches.into_iter().enumerate() {
                let kept =
                    gwt::worktree::on_request::check_branch(project_root, &branch, &active).err();
                reply(RepositoryReply::CleanupCheck {
                    branch,
                    kept,
                    index: offset + 1,
                    total,
                });
            }
        }
        RepositoryRequest::ListFiles {
            worktree,
            directory,
        } => reply(
            repository_screen::list_files(project_root, &worktree, &directory).map_or_else(
                refused,
                |(entries, truncated)| RepositoryReply::Files { entries, truncated },
            ),
        ),
        RepositoryRequest::AutoCleanup => reply(RepositoryReply::AutoCleanup {
            auto_cleanup: repository_screen::auto_cleanup(project_root),
        }),
        RepositoryRequest::SetAutoCleanup { mode } => reply(
            repository_screen::set_auto_cleanup(project_root, mode)
                .map_or_else(refused, |auto_cleanup| RepositoryReply::AutoCleanup {
                    auto_cleanup,
                }),
        ),
        RepositoryRequest::MeasureFolder { worktree } => reply(
            repository_screen::measure_folder(project_root, &worktree, wanted)
                .map_or_else(refused, |size| RepositoryReply::FolderSize { size }),
        ),
        RepositoryRequest::BuildCaches => reply(
            build_caches::list(project_root, running).map_or_else(refused, |build_caches| {
                RepositoryReply::BuildCaches { build_caches }
            }),
        ),
        RepositoryRequest::CheckBuildCache { worktree, measured } => reply(
            build_caches::check(project_root, &worktree, !measured, wanted).map_or_else(
                |kept| RepositoryReply::BuildCacheCheck {
                    kept: Some(kept),
                    bytes: None,
                },
                |bytes| RepositoryReply::BuildCacheCheck { kept: None, bytes },
            ),
        ),
        // Answered where it came in.
        RepositoryRequest::StopMeasuring => {}
        RepositoryRequest::ClearBuildCache { worktree } => reply(
            build_caches::clear(project_root, &worktree, running).map_or_else(refused, |cleared| {
                RepositoryReply::BuildCacheCleared {
                    kept: cleared.kept,
                    bytes: cleared.bytes,
                    free_bytes: cleared.free_bytes,
                }
            }),
        ),
        RepositoryRequest::SavedWork => reply(
            repository_screen::saved_work(project_root).map_or_else(refused, |saved_work| {
                RepositoryReply::SavedWork { saved_work }
            }),
        ),
        RepositoryRequest::CheckSavedWork { commit } => reply(
            repository_screen::check_saved_work(project_root, &commit)
                .map_or_else(refused, |kept| RepositoryReply::SavedWorkCheck { kept }),
        ),
        RepositoryRequest::UnusedProjects => reply(
            repository_screen::unused_projects(project_root)
                .map_or_else(refused, |unused_projects| RepositoryReply::UnusedProjects {
                    unused_projects,
                }),
        ),
        RepositoryRequest::Clearing => reply(
            saved_work::clearing()
                .map_or_else(refused, |clearing| RepositoryReply::Clearing { clearing }),
        ),
        RepositoryRequest::SetClearing {
            allowed,
            saved_work_days,
        } => reply(
            saved_work::set_clearing(allowed, saved_work_days)
                .map_or_else(refused, |clearing| RepositoryReply::Clearing { clearing }),
        ),
        RepositoryRequest::ClearSavedWork { commits } => reply(
            saved_work::clear_picked(project_root, &commits).map_or_else(refused, |cleared| {
                RepositoryReply::SavedWorkCleared { cleared }
            }),
        ),
        RepositoryRequest::SetProjectsAside {
            manifest,
            projects,
            all,
        } => reply(
            repository_screen::set_projects_aside(project_root, &manifest, &projects, all)
                .map_or_else(refused, |(moved, folder)| {
                    RepositoryReply::ProjectsSetAside { moved, folder }
                }),
        ),
        RepositoryRequest::ReadFile { worktree, path } => reply(
            repository_screen::read_file(project_root, &worktree, &path)
                .map_or_else(refused, |content| RepositoryReply::File { content }),
        ),
    }
}
