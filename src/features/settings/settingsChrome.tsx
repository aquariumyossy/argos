import { useEffect, useLayoutEffect, useRef, useState, type MouseEvent, type ReactNode } from "react";
import { createPortal } from "react-dom";

function blockFoldToggle(event: MouseEvent<HTMLElement>) {
  event.preventDefault();
  event.stopPropagation();
}

function placeHelpBubble(button: HTMLButtonElement, bubble: HTMLElement) {
  const pane = button.closest(".settings-main");
  const paneRect = pane?.getBoundingClientRect() ?? {
    left: 8,
    right: window.innerWidth - 8,
    top: 8,
    bottom: window.innerHeight - 8,
    width: window.innerWidth - 16,
  };
  const buttonRect = button.getBoundingClientRect();
  const pad = 8;
  const width = Math.min(320, Math.max(160, paneRect.width - pad * 2));
  bubble.style.width = `${width}px`;
  const height = bubble.offsetHeight;
  let left = buttonRect.left;
  const maxLeft = paneRect.right - pad - width;
  const minLeft = paneRect.left + pad;
  if (left > maxLeft) left = maxLeft;
  if (left < minLeft) left = minLeft;
  let top = buttonRect.bottom + 6;
  const above = buttonRect.top - 6 - height;
  if (top + height > paneRect.bottom - pad && above >= paneRect.top + pad) {
    top = above;
  } else if (top + height > paneRect.bottom - pad) {
    top = Math.max(paneRect.top + pad, paneRect.bottom - pad - height);
  }
  if (top < paneRect.top + pad) top = paneRect.top + pad;
  bubble.style.left = `${left}px`;
  bubble.style.top = `${top}px`;
  bubble.style.visibility = "visible";
  bubble.style.pointerEvents = "auto";
}

export function HelpTip({ text }: { text: string }) {
  const buttonRef = useRef<HTMLButtonElement>(null);
  const bubbleRef = useRef<HTMLSpanElement>(null);
  const closeTimer = useRef<number | null>(null);
  const [open, setOpen] = useState(false);

  function show() {
    if (closeTimer.current != null) window.clearTimeout(closeTimer.current);
    setOpen(true);
  }

  function hideSoon() {
    if (closeTimer.current != null) window.clearTimeout(closeTimer.current);
    closeTimer.current = window.setTimeout(() => setOpen(false), 140);
  }

  useEffect(
    () => () => {
      if (closeTimer.current != null) window.clearTimeout(closeTimer.current);
    },
    [],
  );

  useLayoutEffect(() => {
    if (!open) return;
    const button = buttonRef.current;
    const bubble = bubbleRef.current;
    if (!button || !bubble) return;
    const place = () => placeHelpBubble(button, bubble);
    place();
    const pane = button.closest(".settings-main");
    pane?.addEventListener("scroll", place, { passive: true });
    window.addEventListener("resize", place);
    return () => {
      pane?.removeEventListener("scroll", place);
      window.removeEventListener("resize", place);
    };
  }, [open, text]);

  return (
    <span className="help-tip" onMouseDown={blockFoldToggle} onClick={blockFoldToggle}>
      <button
        ref={buttonRef}
        type="button"
        className="help-tip-btn btn btn-text"
        aria-label="説明"
        aria-expanded={open}
        onMouseEnter={show}
        onMouseLeave={hideSoon}
        onFocus={show}
        onBlur={hideSoon}
        onMouseDown={blockFoldToggle}
        onClick={blockFoldToggle}
      >
        ？
      </button>
      {createPortal(
        <span
          ref={bubbleRef}
          role="tooltip"
          className={open ? "help-tip-bubble is-open" : "help-tip-bubble"}
          onMouseEnter={show}
          onMouseLeave={hideSoon}
        >
          {text}
        </span>,
        document.body,
      )}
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
        <span className="settings-heading">
          <span className="settings-heading-text">{title}</span>
          {tip ? <HelpTip text={tip} /> : null}
        </span>
      </summary>
      <div className="settings-fold-body">{children}</div>
    </details>
  );
}

export function SettingsSection({
  title,
  tip,
  children,
}: {
  title: string;
  tip?: string;
  children: ReactNode;
}) {
  return (
    <section className="settings-card">
      <h2 className="settings-heading">
        <span className="settings-heading-text">{title}</span>
        {tip ? <HelpTip text={tip} /> : null}
      </h2>
      {children}
    </section>
  );
}

export function OnOffField({
  label,
  checked,
  onChange,
}: {
  label: string;
  checked: boolean;
  onChange: (on: boolean) => void;
}) {
  return (
    <label className="setting-line">
      <span className="field-label">{label}</span>
      <span className="field-leader" aria-hidden="true" />
      <select
        aria-label={label}
        value={checked ? "on" : "off"}
        onChange={(event) => onChange(event.target.value === "on")}
      >
        <option value="on">オン</option>
        <option value="off">オフ</option>
      </select>
    </label>
  );
}

export function SettingNumberRow({
  label,
  children,
}: {
  label: string;
  children: ReactNode;
}) {
  return (
    <label className="setting-line">
      <span className="field-label">{label}</span>
      <span className="field-leader" aria-hidden="true" />
      {children}
    </label>
  );
}
