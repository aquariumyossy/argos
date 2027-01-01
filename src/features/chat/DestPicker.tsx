import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type CSSProperties,
} from "react";
import "./chatDestPicker.css";

export type DestItem = {
  id: string;
  title: string;
};

const MENU_MARGIN = 8;
/** Matches `.chat-dest-menu { min-width: 14rem }` before the menu is measured. */
const MENU_MIN_WIDTH = 224;

function placeDestMenu(
  rect: DOMRect,
  dropUp: boolean,
  menuWidth: number,
): CSSProperties {
  const vw = window.innerWidth;
  let left = rect.right - menuWidth;
  if (left < MENU_MARGIN) left = MENU_MARGIN;
  if (left + menuWidth > vw - MENU_MARGIN) {
    left = Math.max(MENU_MARGIN, vw - MENU_MARGIN - menuWidth);
  }
  return {
    position: "fixed",
    top: dropUp ? undefined : rect.bottom + 6,
    bottom: dropUp ? window.innerHeight - rect.top + 6 : undefined,
    left,
    right: "auto",
  };
}

function readLast(key: string): string {
  try {
    return localStorage.getItem(key) ?? "";
  } catch {
    return "";
  }
}

function itemTitle(t: DestItem, fallback: string): string {
  const s = t.title.trim();
  return s || fallback;
}

type Props = {
  className?: string;
  buttonClassName?: string;
  /** Caller picks the trigger kind so it matches neighbouring buttons. */
  triggerKind?: "primary" | "secondary" | "text" | "danger";
  title: string;
  ariaLabel?: string;
  disabled?: boolean;
  children: React.ReactNode;
  newLabel: string;
  emptyLabel: string;
  fallbackTitle: string;
  lastKey: string;
  loadItems: () => Promise<DestItem[]>;
  loadActiveId: () => Promise<string>;
  onPick: (id: "new" | string) => void;
};

export default function DestPicker({
  className,
  buttonClassName,
  triggerKind = "secondary",
  title,
  ariaLabel,
  disabled,
  children,
  newLabel,
  emptyLabel,
  fallbackTitle,
  lastKey,
  loadItems,
  loadActiveId,
  onPick,
}: Props) {
  const [open, setOpen] = useState(false);
  const [dropUp, setDropUp] = useState(false);
  const [menuStyle, setMenuStyle] = useState<CSSProperties>({});
  const [items, setItems] = useState<DestItem[]>([]);
  const [activeId, setActiveId] = useState("");
  const wrapRef = useRef<HTMLDivElement | null>(null);
  const menuRef = useRef<HTMLDivElement | null>(null);
  const triggerRef = useRef<HTMLButtonElement | null>(null);

  const load = useCallback(async () => {
    const list = await loadItems();
    setItems(list);
    try {
      setActiveId(await loadActiveId());
    } catch {
      setActiveId("");
    }
  }, [loadItems, loadActiveId]);

  useEffect(() => {
    if (!open) return;
    void load().catch(() => setItems([]));
  }, [open, load]);

  useEffect(() => {
    if (!open) return;
    const onDoc = (e: MouseEvent) => {
      const el = wrapRef.current;
      if (!el) return;
      if (e.target instanceof Node && !el.contains(e.target)) {
        setOpen(false);
      }
    };
    document.addEventListener("mousedown", onDoc);
    return () => document.removeEventListener("mousedown", onDoc);
  }, [open]);

  useEffect(() => {
    if (!open) return;
    // Capture phase, so the Popup, Preview or pane behind the menu does not close too.
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || e.isComposing) return;
      e.preventDefault();
      e.stopImmediatePropagation();
      setOpen(false);
      triggerRef.current?.focus();
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [open]);

  useLayoutEffect(() => {
    if (!open || !wrapRef.current) return;
    const rect = wrapRef.current.getBoundingClientRect();
    const up = rect.bottom + 260 > window.innerHeight && rect.top > 260;
    setDropUp(up);
    const width = menuRef.current?.offsetWidth || MENU_MIN_WIDTH;
    setMenuStyle(placeDestMenu(rect, up, width));
  }, [open, items]);

  function toggle() {
    if (disabled) return;
    setOpen((v) => {
      const next = !v;
      if (next && wrapRef.current) {
        const rect = wrapRef.current.getBoundingClientRect();
        const up = rect.bottom + 260 > window.innerHeight && rect.top > 260;
        setDropUp(up);
        setMenuStyle(placeDestMenu(rect, up, MENU_MIN_WIDTH));
      }
      return next;
    });
  }

  function pick(id: "new" | string) {
    setOpen(false);
    onPick(id);
  }

  const lastDest = readLast(lastKey);

  return (
    <div
      className={className ? `chat-dest-wrap ${className}` : "chat-dest-wrap"}
      ref={wrapRef}
      onClick={(e) => e.stopPropagation()}
      onMouseDown={(e) => e.stopPropagation()}
    >
      <button
        ref={triggerRef}
        type="button"
        className={`${buttonClassName ?? ""} btn btn-${triggerKind}`.trim()}
        title={title}
        aria-label={ariaLabel ?? title}
        aria-expanded={open}
        aria-haspopup="menu"
        disabled={disabled}
        onClick={toggle}
      >
        {children}
      </button>
      {open ? (
        <div
          ref={menuRef}
          className={dropUp ? "chat-dest-menu up" : "chat-dest-menu"}
          role="menu"
          style={menuStyle}
        >
          <button
            type="button"
            className="chat-dest-item btn btn-text"
            role="menuitem"
            onClick={() => pick("new")}
          >
            {newLabel}
          </button>
          {items.length === 0 ? (
            <p className="chat-dest-empty">{emptyLabel}</p>
          ) : (
            <ul className="chat-dest-list">
              {items.map((t) => {
                const isActive = t.id === activeId;
                const isLast = t.id === lastDest;
                return (
                  <li key={t.id}>
                    <button
                      type="button"
                      className={`${isActive ? "chat-dest-item active" : "chat-dest-item"} btn btn-text`}
                      role="menuitem"
                      onClick={() => pick(t.id)}
                    >
                      <span className="chat-dest-title">
                        {itemTitle(t, fallbackTitle)}
                      </span>
                      {isLast ? (
                        <span className="chat-dest-tag">前回</span>
                      ) : null}
                      {isActive ? (
                        <span className="chat-dest-tag">表示中</span>
                      ) : null}
                    </button>
                  </li>
                );
              })}
            </ul>
          )}
        </div>
      ) : null}
    </div>
  );
}
