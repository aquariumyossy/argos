import { useCallback, useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import "./confirmDialog.css";

export type ConfirmRequest = {
  title: string;
  /** Name or path of the item being acted on. */
  target?: string;
  message: string;
  confirmLabel: string;
  destructive?: boolean;
  /** Use when the element that opened the dialog is gone by the time it renders. */
  returnFocus?: HTMLElement | null;
};

type Props = ConfirmRequest & {
  onConfirm: () => void;
  onCancel: () => void;
};

export function ConfirmDialog({
  title,
  target,
  message,
  confirmLabel,
  destructive = false,
  returnFocus,
  onConfirm,
  onCancel,
}: Props) {
  const titleId = useId();
  const bodyId = useId();
  const cancelRef = useRef<HTMLButtonElement>(null);
  const confirmRef = useRef<HTMLButtonElement>(null);
  const pressedBackdrop = useRef(false);
  const onCancelRef = useRef(onCancel);
  onCancelRef.current = onCancel;

  useLayoutEffect(() => {
    const previous = returnFocus ?? (document.activeElement as HTMLElement | null);
    (destructive ? cancelRef : confirmRef).current?.focus();
    return () => {
      if (previous?.isConnected) previous.focus();
    };
  }, [destructive, returnFocus]);

  useLayoutEffect(() => {
    // Capture phase, so no window or pane shortcut behind the dialog sees the key.
    const onKey = (e: KeyboardEvent) => {
      e.stopImmediatePropagation();
      if (e.key === "Escape") {
        e.preventDefault();
        onCancelRef.current();
        return;
      }
      if (e.key === "Tab") {
        e.preventDefault();
        const next =
          document.activeElement === cancelRef.current ? confirmRef : cancelRef;
        next.current?.focus();
        return;
      }
      // A held Enter that opened the dialog must not also answer it.
      if (e.key === "Enter" && e.repeat) e.preventDefault();
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, []);

  return createPortal(
    <div
      className="argos-confirm-backdrop"
      onMouseDown={(e) => {
        e.stopPropagation();
        pressedBackdrop.current = e.target === e.currentTarget;
        if (pressedBackdrop.current) e.preventDefault();
      }}
      onClick={(e) => {
        e.stopPropagation();
        if (e.target === e.currentTarget && pressedBackdrop.current) onCancel();
      }}
      onDoubleClick={(e) => e.stopPropagation()}
    >
      <div
        className="argos-confirm"
        role="alertdialog"
        aria-modal="true"
        aria-labelledby={titleId}
        aria-describedby={bodyId}
        tabIndex={-1}
      >
        <h2 id={titleId} className="argos-confirm-title">
          {title}
        </h2>
        <div id={bodyId} className="argos-confirm-body">
          {target ? <p className="argos-confirm-target">{target}</p> : null}
          <p className="argos-confirm-message">{message}</p>
        </div>
        <div className="argos-confirm-actions">
          <button ref={cancelRef} type="button" className="argos-confirm-btn btn btn-secondary" onClick={onCancel}>
            キャンセル
          </button>
          <button
            ref={confirmRef}
            type="button"
            className={`argos-confirm-btn ${destructive ? "is-danger" : "is-primary"} ${destructive ? "btn btn-danger" : "btn btn-primary"}`}
            onClick={onConfirm}
          >
            {confirmLabel}
          </button>
        </div>
      </div>
    </div>,
    document.body,
  );
}

/**
 * In-app replacement for the native confirm box. The Tauri dialog plugin turns
 * that into an async function, so a synchronous check of it always passes.
 * Render `confirmDialog` once and `await confirm(...)` before the action.
 */
export function useConfirm() {
  const [request, setRequest] = useState<(ConfirmRequest & { id: number }) | null>(null);
  const resolveRef = useRef<((ok: boolean) => void) | null>(null);
  const nextId = useRef(0);

  const settle = useCallback((ok: boolean) => {
    const resolve = resolveRef.current;
    resolveRef.current = null;
    setRequest(null);
    resolve?.(ok);
  }, []);

  useEffect(
    () => () => {
      resolveRef.current?.(false);
      resolveRef.current = null;
    },
    [],
  );

  const confirm = useCallback(
    (next: ConfirmRequest) =>
      new Promise<boolean>((resolve) => {
        resolveRef.current?.(false);
        resolveRef.current = resolve;
        nextId.current += 1;
        setRequest({ ...next, id: nextId.current });
      }),
    [],
  );

  const confirmDialog = request ? (
    <ConfirmDialog
      {...request}
      key={request.id}
      onConfirm={() => settle(true)}
      onCancel={() => settle(false)}
    />
  ) : null;

  return { confirm, confirmDialog };
}
