import { useEffect, useId, useRef, useState } from "react";

type Props = {
  endpointIndex: number;
  value: string;
  options: string[];
  onChange: (value: string) => void;
};

export function LlmEndpointModelField({ endpointIndex, value, options, onChange }: Props) {
  const [open, setOpen] = useState(false);
  const rootRef = useRef<HTMLDivElement>(null);
  const reactId = useId();
  const listId = `llm-model-list-${endpointIndex}-${reactId.replace(/:/g, "")}`;
  const ariaLabel = `接続先 ${endpointIndex + 1} のモデル`;
  const showPicker = options.length > 0;

  useEffect(() => {
    if (!open) return;
    const onDocMouse = (event: MouseEvent) => {
      const target = event.target;
      if (!(target instanceof Node)) return;
      if (rootRef.current?.contains(target)) return;
      setOpen(false);
    };
    const onDocKey = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      setOpen(false);
    };
    document.addEventListener("mousedown", onDocMouse);
    document.addEventListener("keydown", onDocKey);
    return () => {
      document.removeEventListener("mousedown", onDocMouse);
      document.removeEventListener("keydown", onDocKey);
    };
  }, [open]);

  return (
    <div className="llm-model-field" ref={rootRef}>
      <input
        type="text"
        role="combobox"
        aria-label={ariaLabel}
        aria-expanded={showPicker ? open : false}
        aria-controls={showPicker && open ? listId : undefined}
        aria-autocomplete="list"
        value={value}
        placeholder="空なら一覧の先頭"
        onChange={(event) => onChange(event.target.value)}
      />
      {showPicker ? (
        <button
          type="button"
          className="llm-model-field-picker btn btn-text"
          aria-label={`接続先 ${endpointIndex + 1} のモデル一覧を表示`}
          aria-expanded={open}
          aria-controls={listId}
          onClick={() => setOpen((wasOpen) => !wasOpen)}
        >
          ▼
        </button>
      ) : null}
      {showPicker && open ? (
        <ul id={listId} className="llm-model-field-list" role="listbox" aria-label={ariaLabel}>
          {options.map((id) => (
            <li
              key={id}
              role="option"
              aria-selected={id === value}
              className={id === value ? "is-selected" : undefined}
              onMouseDown={(event) => event.preventDefault()}
              onClick={() => {
                onChange(id);
                setOpen(false);
              }}
            >
              {id}
            </li>
          ))}
        </ul>
      ) : null}
    </div>
  );
}