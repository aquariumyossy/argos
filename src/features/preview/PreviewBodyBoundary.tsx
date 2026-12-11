import { Component, type ErrorInfo, type ReactNode } from "react";

type Props = { children: ReactNode };
type State = { failed: boolean };

/** A throw while painting the preview body keeps the window chrome and shows a message. */
export class PreviewBodyBoundary extends Component<Props, State> {
  state: State = { failed: false };

  static getDerivedStateFromError(): State {
    return { failed: true };
  }

  componentDidCatch(error: Error, info: ErrorInfo) {
    console.error(error, info);
  }

  render() {
    if (this.state.failed) {
      return <div className="preview-empty">本文を表示できませんでした</div>;
    }
    return this.props.children;
  }
}
