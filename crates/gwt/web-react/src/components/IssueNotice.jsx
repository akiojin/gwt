import { Component } from "react";
import { say } from "../../../web/say.js";

// The cause is read in the notification center, which this opens.
export function IssueNotice({ notice, onOpen }) {
  return <button type="button" className="knowledge-row-badge knowledge-notification-badge" data-tone="blocked" aria-haspopup="dialog"
    onClick={() => onOpen(notice)}>{say`${notice.label} · Details`}</button>;
}

// A part that cannot be drawn says so in its place, until its next view.
// `onFailed` reports the cause and answers the notice to show.
export class RenderGuard extends Component {
  state = { view: this.props.view, notice: null };

  static getDerivedStateFromProps({ view }, state) {
    return view === state.view ? null : { view, notice: null };
  }

  static getDerivedStateFromError(error) {
    return { failure: String(error?.message || error) };
  }

  componentDidCatch(error) {
    this.setState({ failure: null, notice: this.props.onFailed(String(error?.message || error)) });
  }

  render() {
    if (this.state.failure) return null;
    return this.state.notice ? <IssueNotice notice={this.state.notice} onOpen={this.props.onOpen} /> : this.props.children;
  }
}
