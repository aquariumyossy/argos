import type { MouseEvent, ReactNode } from "react";

function blockFoldToggle(event: MouseEvent<HTMLElement>) {
  event.preventDefault();
  event.stopPropagation();
}

export function HelpTip({ text }: { text: string }) {
  return (
    <span className="help-tip" onMouseDown={blockFoldToggle} onClick={blockFoldToggle}>
      <button
        type="button"
        className="help-tip-btn"
        aria-label="説明"
        onMouseDown={blockFoldToggle}
        onClick={blockFoldToggle}
      >
        ？
      </button>
      <span role="tooltip" className="help-tip-bubble">
        {text}
      </span>
    </span>
  );
}

export function SettingsFold({
  title,
  tip,
  children,
}: {
  title: string;
  tip?: string;
  children: ReactNode;
}) {
  return (
    <details className="settings-fold">
      <summary
        onClickCapture={(event) => {
          const target = event.target;
          if (target instanceof Element && target.closest(".help-tip")) {
            event.preventDefault();
          }
        }}
      >
        <span className="settings-fold-title">{title}</span>
        {tip ? <HelpTip text={tip} /> : null}
      </summary>
      <div className="settings-fold-body">{children}</div>
    </details>
  );
}
