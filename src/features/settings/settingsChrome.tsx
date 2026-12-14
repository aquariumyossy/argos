import type { ReactNode } from "react";

export function HelpTip({ text }: { text: string }) {
  return (
    <span className="help-tip">
      <button
        type="button"
        className="help-tip-btn"
        aria-label="説明"
        onMouseDown={(event) => event.stopPropagation()}
        onClick={(event) => {
          event.preventDefault();
          event.stopPropagation();
        }}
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
      <summary>
        <span className="settings-fold-title">{title}</span>
        {tip ? <HelpTip text={tip} /> : null}
      </summary>
      <div className="settings-fold-body">{children}</div>
    </details>
  );
}
