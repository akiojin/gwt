//! Temporary GUI adapter while the launch caller is moved to the daemon.
use super::{AppEventProxy, UserEvent};
pub(super) fn start(proxy: AppEventProxy, window_id: String) -> gwt::project_runtime::launch_output_mirror::DockerLaunchOutputMirror {
    gwt::project_runtime::launch_output_mirror::DockerLaunchOutputMirror::start_with_hub(
        gwt_core::process_console::global(), move |data| {
            proxy.send(UserEvent::LaunchTerminalOutput { window_id: window_id.clone(), data });
        },
    )
}
