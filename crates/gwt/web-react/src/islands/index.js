import { TerminalHost } from "../hosts/TerminalHost.jsx";
import { AgentKanban } from "../surfaces/AgentKanban.jsx";
import { WorkTerminalHeader, WorksOverview } from "../surfaces/WorksOverview.jsx";
import { BoardFrame } from "../surfaces/BoardFrame.jsx";
import { BoardToolbar, BoardWorks } from "../surfaces/BoardToolbar.jsx";
import { LogsWindow } from "../surfaces/LogEntries.jsx";
import { BoardComposer } from "../surfaces/BoardComposer.jsx";
import { BoardTimeline } from "../surfaces/BoardTimeline.jsx";
import { PmSettingsPanel } from "../surfaces/PmSettingsPanel.jsx";
import { UpdateModal } from "../surfaces/UpdateModal.jsx";
export { ensureUpdateShell, setUpdateDetailVisibility, removeLegacyUpdateSurfaces } from "../hosts/update.js";
import { ManualUpdateCheck } from "../surfaces/ManualUpdateCheck.jsx";
import { UpdateCta } from "../surfaces/UpdateCta.jsx";
import { ProviderUsage, UsageSettings } from "../surfaces/ProviderUsage.jsx";
import { NotificationCenter } from "../surfaces/NotificationCenter.jsx";
import { ToastStack } from "../surfaces/ToastStack.jsx";
import { NotificationOffer, NotificationSettings } from "../surfaces/NotificationSettings.jsx";
import { CustomAgentEnvEditor } from "../surfaces/CustomAgentEnvEditor.jsx";
import { HookCenter } from "../surfaces/HookCenter.jsx";
import { IndexSettings } from "../surfaces/IndexSettings.jsx";
import { SearchWindow } from "../surfaces/SearchWindow.jsx";
import { ProfileWindow } from "../surfaces/ProfileWindow.jsx";
import { ProjectExecutionStatus } from "../surfaces/ProjectExecutionStatus.jsx";
import { RouteNotFound } from "../surfaces/RouteNotFound.jsx";
import { AttachmentProgress, TerminalContextMenu, TerminalTextPreview } from "../surfaces/TerminalParts.jsx";
export { bindControlExplanations, setControlExplanation } from "../hosts/controlExplanations.js";
export { createFocusTrap } from "../hosts/createFocusTrap.js";
export { renderUiContent } from "../hosts/renderUiContent.js";
export { focusElement, focusWithoutScroll, revealNotification } from "../hosts/focus.js";
export { restoreScrollAnchor, scrollIntoCenter, scrollToEnd, setScrollTop } from "../hosts/scroll.js";
export { focusTerminal, setPaneHidden, writeTerminal } from "../hosts/terminal.js";
export { copyThroughSelection } from "../hosts/clipboard.js";
export { createCanvas, createDialogShell, createPageMain, focusPage, loadPageModule, markPageRoute, markPageView, replacePage, setDocumentTheme, setPageIcon } from "../hosts/page.js";
import { BugReport } from "../surfaces/BugReport.jsx";
import { ReleaseNotesWindow } from "../surfaces/ReleaseNotesWindow.jsx";
import { ProjectCloneModal } from "../surfaces/ProjectCloneModal.jsx";
import { WindowHeader } from "../surfaces/WindowHeader.jsx";
import { WorkspaceResumePicker } from "../surfaces/WorkspaceResumePicker.jsx";
import { BranchCleanupModal } from "../surfaces/BranchCleanupModal.jsx";
import { MigrationModal } from "../surfaces/MigrationModal.jsx";
import { LaunchWizard } from "../surfaces/LaunchWizard.jsx";
// React islands: mount points that let unmigrated imperative surfaces host a
// React surface during the staged migration (SPEC #6943 FR-004).
import { createElement } from "react";
import { flushSync } from "react-dom";
import { createRoot } from "react-dom/client";
export { createToastRegion, createIslandContainer, createDetachedIslandContainer, placeIslandContainer, removeIslandContainer } from "../hosts/island-container.js";
import { WorkspaceStateNotice } from "../surfaces/WorkspaceStateNotice.jsx";
import { ThemeToggle } from "../surfaces/ThemeToggle.jsx";
import { ConnectionOverlay } from "../surfaces/ConnectionOverlay.jsx";
import { RenderDegradationBanner } from "../surfaces/RenderDegradationBanner.jsx";
import { HomeTasks } from "../surfaces/HomeTasks.jsx";
import { ToolNavigation } from "../components/ToolNavigation.jsx";
import { ExecutionEnvironments } from "../surfaces/ExecutionEnvironments.jsx";
import { AppFooter, AppFooterPm, AppHeader, AppHeaderContext, AppHeaderNav, AppSide, AppTabs, ProjectScreens } from "../surfaces/AppChrome.jsx";
import { PmExecutionEnvironments, ProjectExecutionEnvironments } from "../surfaces/ProjectExecutionEnvironments.jsx";
import { IssueWindow } from "../surfaces/IssueWindow.jsx";
import { IssueWindowHeader } from "../surfaces/IssueWindowHeader.jsx";
import { NewIssue } from "../surfaces/NewIssue.jsx";
import { HotkeyReference } from "../surfaces/HotkeyReference.jsx";
import { HubNotices, HubProjects } from "../surfaces/HubProjects.jsx";
import { IssueOther } from "../surfaces/IssueOther.jsx";
import { OpenProjectPathDialog } from "../surfaces/OpenProjectPath.jsx";
import { ProjectEntry } from "../surfaces/ProjectEntry.jsx";
import { HomePlaces } from "../surfaces/HomePlaces.jsx";
import { StatusStrip } from "../surfaces/StatusStrip.jsx";
import { ProjectAgents } from "../surfaces/ProjectAgents.jsx";
import { ProjectSpecs } from "../surfaces/ProjectSpecs.jsx";
import { ProjectThemes } from "../surfaces/ProjectThemes.jsx";
import { RepositoryScreen } from "../surfaces/RepositoryScreen.jsx";
import { MemberRemoval } from "../surfaces/MemberRemoval.jsx";
import { MonitorView } from "../surfaces/MonitorViews.jsx";
import { AgentHistoryPlans } from "../surfaces/AgentHistoryPlans.jsx";
import { CrewSettings } from "../surfaces/CrewSettings.jsx";
import { InitialSetup } from "../surfaces/InitialSetup.jsx";
import { ProjectsFolder } from "../surfaces/ProjectsFolder.jsx";
import { OpenProject } from "../surfaces/OpenProject.jsx";
import { FirstRunSetup } from "../surfaces/FirstRunSetup.jsx";
import { CloseProjectModal } from "../surfaces/CloseProjectModal.jsx";
import { ProjectAutonomy } from "../surfaces/ProjectAutonomy.jsx";
export { projectAutonomyState } from "../surfaces/ProjectAutonomy.jsx";
import { PhoneConnection } from "../surfaces/PhoneConnection.jsx";
import { TaskConversation } from "../surfaces/TaskConversation.jsx";
import { GithubAppDialogs, GithubAppSetup, GithubApps, GithubIdentity } from "../surfaces/GithubApps.jsx";
import { DeveloperMode } from "../surfaces/DeveloperMode.jsx";
import { OwnComputers } from "../surfaces/OwnComputers.jsx";
import { TeamSettings } from "../surfaces/TeamSettings.jsx";

const islands = Object.freeze({
  "update-modal": UpdateModal,
  "manual-update-check": ManualUpdateCheck,
  "update-cta": UpdateCta,
  "provider-usage": ProviderUsage,
  "usage-settings": UsageSettings,
  "notification-center": NotificationCenter,
  "toast-stack": ToastStack,
  "notification-settings": NotificationSettings,
  "notification-offer": NotificationOffer,
  "pm-settings": PmSettingsPanel,
  "custom-agent-env-editor": CustomAgentEnvEditor,
  "hook-center": HookCenter,
  "index-settings": IndexSettings,
  "search-window": SearchWindow,
  "profile-window": ProfileWindow,
  "issue-window": IssueWindow,
  "issue-window-header": IssueWindowHeader,
  "new-issue": NewIssue,
  "hotkey-reference": HotkeyReference,
  "window-header": WindowHeader,
  "status-strip": StatusStrip,
  "hub-notices": HubNotices,
  "hub-projects": HubProjects,
  "issue-other": IssueOther,
  "open-project-path-dialog": OpenProjectPathDialog,
  "project-entry": ProjectEntry,
  "attachment-progress": AttachmentProgress,
  "terminal-context-menu": TerminalContextMenu,
  "terminal-text-preview": TerminalTextPreview,
  "terminal-host": TerminalHost,
  "project-execution-status": ProjectExecutionStatus,
  "route-not-found": RouteNotFound,
  "release-notes": ReleaseNotesWindow,
  "bug-report": BugReport,
  "workspace-state-notice": WorkspaceStateNotice,
  "logs-window": LogsWindow,
  "agent-kanban": AgentKanban,
  "works-overview": WorksOverview,
  "work-terminal-header": WorkTerminalHeader,
  "monitor-view": MonitorView,
  "board-frame": BoardFrame,
  "board-toolbar": BoardToolbar,
  "board-works": BoardWorks,
  "board-composer": BoardComposer,
  "board-timeline": BoardTimeline,
  "theme-toggle": ThemeToggle,
  "connection-overlay": ConnectionOverlay,
  "render-degradation-banner": RenderDegradationBanner,
  "home-tasks": HomeTasks,
  "tool-navigation": ToolNavigation,
  "execution-environments": ExecutionEnvironments,
  "app-header": AppHeader,
  "app-header-nav": AppHeaderNav,
  "app-side": AppSide,
  "app-tabs": AppTabs,
  "project-screens": ProjectScreens,
  "app-header-context": AppHeaderContext,
  "app-footer": AppFooter,
  "app-footer-pm": AppFooterPm,
  "project-execution-environments": ProjectExecutionEnvironments,
  "pm-execution-environments": PmExecutionEnvironments,
  "home-conversation": HomePlaces,
  "project-agents": ProjectAgents,
  "project-specs": ProjectSpecs,
  "project-themes": ProjectThemes,
  "repository-screen": RepositoryScreen,
  "member-removal": MemberRemoval,
  "agent-history-plans": AgentHistoryPlans,
  "first-run-setup": FirstRunSetup,
  "crew-settings": CrewSettings,
  "initial-setup": InitialSetup,
  "projects-folder": ProjectsFolder,
  "open-project": OpenProject,
  "project-autonomy": ProjectAutonomy,
  "phone-connection": PhoneConnection,
  "github-app-dialogs": GithubAppDialogs,
  "github-app-setup": GithubAppSetup,
  "github-apps": GithubApps,
  "github-identity": GithubIdentity,
  "developer-mode": DeveloperMode,
  "task-conversation": TaskConversation,
  "own-computers": OwnComputers,
  "team-settings": TeamSettings,
  "workspace-resume-picker": WorkspaceResumePicker,
  "branch-cleanup-modal": BranchCleanupModal,
  "project-clone-modal": ProjectCloneModal,
  "migration-modal": MigrationModal,
  "launch-wizard": LaunchWizard,
  "close-project-modal": CloseProjectModal,
});

export function mountIsland(name, container, props) {
  const Component = islands[name];
  if (!Component) throw new Error(`Unknown React island: ${name}`);
  const root = createRoot(container);
  let mounted = true;
  const render = next => flushSync(() => root.render(createElement(Component, next)));
  render(props);
  return {
    update(next) {
      if (!mounted) throw new Error(`React island ${name} is unmounted`);
      render(next);
    },
    unmount() {
      if (!mounted) return;
      mounted = false;
      root.unmount();
    },
  };
}
