import { TerminalHost } from "../hosts/TerminalHost.jsx";
import { AgentKanban } from "../surfaces/AgentKanban.jsx";
import { MessageStorage } from "../surfaces/MessageStorage.jsx";
import { LogsWindow } from "../surfaces/LogEntries.jsx";
import { PmOverview } from "../surfaces/PmOverview.jsx";
import { PmReview } from "../surfaces/PmReview.jsx";
import { PmSettingsPanel } from "../surfaces/PmSettingsPanel.jsx";
import { ProjectCleanup } from "../surfaces/ProjectCleanup.jsx";
import { ProjectContainers } from "../surfaces/ProjectContainers.jsx";
import { StandingInstructions } from "../surfaces/StandingInstructions.jsx";
import { UpdateModal } from "../surfaces/UpdateModal.jsx";
export { ensureUpdateShell, setUpdateDetailVisibility, removeLegacyUpdateSurfaces } from "../hosts/update.js";
import { ManualUpdateCheck } from "../surfaces/ManualUpdateCheck.jsx";
import { UpdateCta } from "../surfaces/UpdateCta.jsx";
import { ProviderUsage } from "../surfaces/ProviderUsage.jsx";
import { NotificationCenter } from "../surfaces/NotificationCenter.jsx";
import { ToastStack } from "../surfaces/ToastStack.jsx";
import { NotificationOffer, NotificationSettings } from "../surfaces/NotificationSettings.jsx";
import { ProjectMemory } from "../surfaces/ProjectMemory.jsx";
import { ProjectScripts } from "../surfaces/ProjectScripts.jsx";
import { SearchWindow } from "../surfaces/SearchWindow.jsx";
import { ProfileWindow } from "../surfaces/ProfileWindow.jsx";
import { RouteNotFound } from "../surfaces/RouteNotFound.jsx";
import { AttachmentProgress, TerminalContextMenu } from "../surfaces/TerminalParts.jsx";
export { bindControlExplanations, setControlExplanation } from "../hosts/controlExplanations.js";
export { createFocusTrap } from "../hosts/createFocusTrap.js";
export { renderUiContent } from "../hosts/renderUiContent.js";
export { typesByTouch } from "../hosts/keys.js";
export { focusElement, focusWhenShown, focusWithoutScroll, revealNotification } from "../hosts/focus.js";
export { restoreScrollAnchor, scrollIntoCenter, scrollToEnd, setScrollTop } from "../hosts/scroll.js";
export { chooseFiles } from "../hosts/file-input.js";
export { focusTerminal, markPhoneGrid, moveTerminal, setPaneHidden, writeTerminal } from "../hosts/terminal.js";
export { copyText, copyThroughSelection } from "../hosts/clipboard.js";
export { createCanvas, createDialogShell, createPageMain, focusPage, keepKeyboardOnScreen, loadPageModule, markPageRoute, markPageView, nameMain, replacePage, setCovered, setDocumentTheme, setNavigationHidden, setPageIcon } from "../hosts/page.js";
import { BugReport } from "../surfaces/BugReport.jsx";
import { ReleaseNotesWindow } from "../surfaces/ReleaseNotesWindow.jsx";
import { WorkspaceWindow } from "../surfaces/WorkspaceWindow.jsx";
import { BranchCleanupModal } from "../surfaces/BranchCleanupModal.jsx";
import { MigrationModal } from "../surfaces/MigrationModal.jsx";
import { LaunchWizard } from "../surfaces/LaunchWizard.jsx";
import { GithubSignIn } from "../surfaces/GithubSignIn.jsx";
// React islands: mount points that let unmigrated imperative surfaces host a
// React surface during the staged migration (SPEC #6943 FR-004).
import { mountInPage } from "./PageRoot.jsx";
export { markIslands, unmountIslandsAfter } from "./PageRoot.jsx";
export { keepNavigationScroll, keepPage, keepProjectParts } from "../hosts/project-parts.js";
export { createWindowElement } from "../hosts/window-element.js";
export { parkLiveView, showLiveView } from "../hosts/live-view.js";
export { createToastRegion, createIslandContainer, createDetachedIslandContainer, placeIslandContainer, removeIslandContainer } from "../hosts/island-container.js";
import { WorkspaceStateNotice } from "../surfaces/WorkspaceStateNotice.jsx";
import { ThemeToggle } from "../surfaces/ThemeToggle.jsx";
import { ConnectionOverlay } from "../surfaces/ConnectionOverlay.jsx";
import { RenderDegradationBanner } from "../surfaces/RenderDegradationBanner.jsx";
import { ExecutionEnvironments } from "../surfaces/ExecutionEnvironments.jsx";
import { AppFooter, AppHeader, AppHeaderContext, AppHeaderNav, AppSide, AppTabs, ProjectScreens } from "../surfaces/AppChrome.jsx";
import { ProjectExecutionEnvironments } from "../surfaces/ProjectExecutionEnvironments.jsx";
import { IssueWindow } from "../surfaces/IssueWindow.jsx";
import { NewIssue } from "../surfaces/NewIssue.jsx";
import { Guide } from "../surfaces/Guide.jsx";
import { HotkeyReference } from "../surfaces/HotkeyReference.jsx";
import { HubNotices, HubProjects } from "../surfaces/HubProjects.jsx";
import { IssueOther } from "../surfaces/IssueOther.jsx";
import { ProjectEntry } from "../surfaces/ProjectEntry.jsx";
import { HomeScreen } from "../surfaces/HomeScreen.jsx";
import { SettingsWindow } from "../surfaces/SettingsWindow.jsx";
import { FooterInfo } from "../surfaces/FooterInfo.jsx";
import { StatusStrip } from "../surfaces/StatusStrip.jsx";
import { ProjectSpecs } from "../surfaces/ProjectSpecs.jsx";
import { ProjectRequest } from "../surfaces/ProjectRequest.jsx";
import { ProjectThemes } from "../surfaces/ProjectThemes.jsx";
import { RepositoryScreen } from "../surfaces/RepositoryScreen.jsx";
import { AgentHistory } from "../surfaces/AgentHistory.jsx";
import { InitialSetup } from "../surfaces/InitialSetup.jsx";
import { RegistrationNotice } from "../surfaces/RegistrationNotice.jsx";
import { ProjectsFolder } from "../surfaces/ProjectsFolder.jsx";
import { OpenProject } from "../surfaces/OpenProject.jsx";
import { FirstRunSetup } from "../surfaces/FirstRunSetup.jsx";
import { ConfirmSheet } from "../surfaces/ConfirmSheet.jsx";
import { StartByHand } from "../surfaces/StartByHand.jsx";
import { ClearableScreen } from "../surfaces/ClearableScreen.jsx";
import { CloseProjectModal } from "../surfaces/CloseProjectModal.jsx";
import { ProjectAutonomy } from "../surfaces/ProjectAutonomy.jsx";
export { projectAutonomyState } from "../surfaces/ProjectAutonomy.jsx";
import { PhoneConnection } from "../surfaces/PhoneConnection.jsx";
import { SplitSurfaces } from "../surfaces/SplitSurfaces.jsx";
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
  "notification-center": NotificationCenter,
  "toast-stack": ToastStack,
  "notification-settings": NotificationSettings,
  "notification-offer": NotificationOffer,
  "pm-settings": PmSettingsPanel,
  "project-memory": ProjectMemory,
  "project-scripts": ProjectScripts,
  "settings-window": SettingsWindow,
  "search-window": SearchWindow,
  "profile-window": ProfileWindow,
  "issue-window": IssueWindow,
  "new-issue": NewIssue,
  guide: Guide,
  "hotkey-reference": HotkeyReference,
  "workspace-window": WorkspaceWindow,
  "footer-info": FooterInfo,
  "status-strip": StatusStrip,
  "hub-notices": HubNotices,
  "hub-projects": HubProjects,
  "issue-other": IssueOther,
  "project-entry": ProjectEntry,
  "attachment-progress": AttachmentProgress,
  "terminal-context-menu": TerminalContextMenu,
  "terminal-host": TerminalHost,
  "route-not-found": RouteNotFound,
  "release-notes": ReleaseNotesWindow,
  "bug-report": BugReport,
  "workspace-state-notice": WorkspaceStateNotice,
  "message-storage": MessageStorage,
  "logs-window": LogsWindow,
  "agent-kanban": AgentKanban,
  "theme-toggle": ThemeToggle,
  "connection-overlay": ConnectionOverlay,
  "render-degradation-banner": RenderDegradationBanner,
  "execution-environments": ExecutionEnvironments,
  "app-header": AppHeader,
  "app-header-nav": AppHeaderNav,
  "app-side": AppSide,
  "app-tabs": AppTabs,
  "project-screens": ProjectScreens,
  "app-header-context": AppHeaderContext,
  "app-footer": AppFooter,
  "project-execution-environments": ProjectExecutionEnvironments,
  "home-conversation": HomeScreen,
  "project-specs": ProjectSpecs,
  "project-request": ProjectRequest,
  "project-themes": ProjectThemes,
  "repository-screen": RepositoryScreen,
  "agent-history": AgentHistory,
  "first-run-setup": FirstRunSetup,
  "initial-setup": InitialSetup,
  "projects-folder": ProjectsFolder,
  "registration-notice": RegistrationNotice,
  "open-project": OpenProject,
  "project-autonomy": ProjectAutonomy,
  "phone-connection": PhoneConnection,
  "github-app-dialogs": GithubAppDialogs,
  "github-app-setup": GithubAppSetup,
  "github-apps": GithubApps,
  "github-identity": GithubIdentity,
  "developer-mode": DeveloperMode,
  "own-computers": OwnComputers,
  "team-settings": TeamSettings,
  "pm-overview": PmOverview,
  "pm-review": PmReview,
  "project-cleanup": ProjectCleanup,
  "project-containers": ProjectContainers,
  "standing-instructions": StandingInstructions,
  "task-conversation": TaskConversation,
  "split-surfaces": SplitSurfaces,
  "branch-cleanup-modal": BranchCleanupModal,
  "migration-modal": MigrationModal,
  "launch-wizard": LaunchWizard,
  "github-sign-in": GithubSignIn,
  "clearable-screen": ClearableScreen,
  "close-project-modal": CloseProjectModal,
  "confirm-sheet": ConfirmSheet,
  "start-by-hand": StartByHand,
});

export function mountIsland(name, container, props) {
  const Component = islands[name];
  if (!Component) throw new Error(`Unknown React island: ${name}`);
  const island = mountInPage(Component, container, props);
  let mounted = true;
  return {
    update(next) {
      if (!mounted) throw new Error(`React island ${name} is unmounted`);
      island.update(next);
    },
    unmount() {
      if (!mounted) return;
      mounted = false;
      island.unmount();
    },
  };
}
