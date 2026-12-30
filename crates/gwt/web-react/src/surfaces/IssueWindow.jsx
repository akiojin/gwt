import { memo, useLayoutEffect, useRef } from "react";
import { IssueNotice, RenderGuard } from "../components/IssueNotice.jsx";
import { useControlExplanations } from "../hosts/useControlExplanations.js";
import { IssueDetail } from "./IssueDetail.jsx";
import { IssuePairs } from "./IssuePairs.jsx";
import { TasksScreen } from "./TasksScreen.jsx";
import { say } from "../../../web/say.js";

// The Tasks tab: the list, the terminals side by side, the work without an
// issue, and the issue that is open beside them. `view` holds what each part
// shows, and a part whose view is the same object is not drawn again.
const Tasks = memo(TasksScreen);
const Pairs = memo(IssuePairs);
const Detail = memo(IssueDetail);

// The other work is a surface of its own, which places itself in here.
const OtherWork = memo(function OtherWork({ place }) {
  const host = useRef(null);
  useLayoutEffect(() => { place(host.current); }, [place]);
  return <div ref={host} className="react-island" />;
});

export function IssueWindow({ view, actions }) {
  const root = useRef(null);
  const pane = useRef(null);
  const { returnFocus } = useControlExplanations(root, `issue-control-explanation-${view.id}`);
  useLayoutEffect(() => { if (view.focusDetail) returnFocus(pane.current); }, [view.focusDetail]);
  const guard = { onFailed: actions.renderFailed, onOpen: actions.openNotice };
  return (
    <div ref={root} className="knowledge-root issue-bridge-root" data-view-mode={view.pairs ? "split" : "list"} data-preview-hidden={String(view.detailHidden)}
      onMouseDown={actions.pressed}>
      <div className="knowledge-split workspace-split issue-list-shell">
        <div className="knowledge-list-pane tasks-page">
          <div className="tasks-screen">
            {view.tasks ? <RenderGuard view={view.tasks} {...guard}><Tasks view={view.tasks} selected={view.selected} actions={actions.tasks} /></RenderGuard> : null}
          </div>
          <div className="knowledge-list" role="list" aria-label={say`Terminals and other work`} hidden={view.listHidden}>
            {view.notice ? <IssueNotice notice={view.notice} onOpen={actions.openNotice} /> : null}
            {view.pairs && !view.notice ? <RenderGuard view={view.pairs} {...guard}><Pairs pairs={view.pairs} choices={view.pairChoices} selected={view.selected} actions={actions.pairs} /></RenderGuard> : null}
            <OtherWork place={actions.placeOtherWork} />
          </div>
        </div>
        <div ref={pane} className="knowledge-detail-pane modal-shell issue-preview-shell" role="dialog" aria-modal="false" aria-label={say`Task preview`} tabIndex={-1}
          hidden={view.detail?.hidden === true}
          onKeyDown={event => {
            if (event.key !== "Escape" || view.detailHidden) return;
            event.stopPropagation();
            actions.detail.closePreview();
          }}>
          {view.detail ? <Detail view={view.detail} actions={actions.detail} /> : null}
        </div>
      </div>
    </div>
  );
}
