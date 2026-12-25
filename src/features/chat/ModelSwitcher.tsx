import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

type ModelChoiceGroup = {
  endpoint: number;
  url: string;
  models: string[];
};

type ModelChoices = {
  activeEndpoint: number | null;
  activeModel: string;
  groups: ModelChoiceGroup[];
};

type ModelSwitcherProps = {
  model: string;
  threadId: string | null;
  disabled: boolean;
  onSelected: () => void;
  onError: (message: string) => void;
};

const PANEL_WIDTH = 320;

function serverLabel(group: ModelChoiceGroup): string {
  let host = "";
  try {
    host = new URL(group.url).host;
  } catch {
    host = "";
  }
  const name = `接続先 ${group.endpoint + 1}`;
  return host ? `${name}（${host}）` : name;
}

export default function ModelSwitcher({
  model,
  threadId,
  disabled,
  onSelected,
  onError,
}: ModelSwitcherProps) {
  const [open, setOpen] = useState(false);
  const [choices, setChoices] = useState<ModelChoices | null>(null);
  const [loading, setLoading] = useState(false);
  const [alignRight, setAlignRight] = useState(false);
  const rootRef = useRef<HTMLDivElement | null>(null);
  const request = useRef(0);

  useEffect(() => {
    if (disabled) setOpen(false);
  }, [disabled]);

  useEffect(() => {
    setOpen(false);
  }, [threadId]);

  useEffect(() => {
    if (!open) return;
    const onDoc = (event: MouseEvent) => {
      const target = event.target;
      if (!(target instanceof Node)) return;
      if (rootRef.current?.contains(target)) return;
      setOpen(false);
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") setOpen(false);
    };
    document.addEventListener("mousedown", onDoc);
    window.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDoc);
      window.removeEventListener("keydown", onKey);
    };
  }, [open]);

  async function load() {
    const turn = ++request.current;
    const args = threadId ? { threadId } : {};
    setChoices(null);
    setLoading(true);
    try {
      // Saved models appear at once. A slow server only delays its own list.
      for (const askServers of [false, true]) {
        const next = await invoke<ModelChoices>("llm_model_choices", {
          ...args,
          fetch: askServers,
        });
        if (request.current !== turn) return;
        setChoices(next);
      }
    } catch (error) {
      if (request.current === turn) onError(String(error));
    } finally {
      if (request.current === turn) setLoading(false);
    }
  }

  function toggle() {
    if (open) {
      setOpen(false);
      return;
    }
    const left = rootRef.current?.getBoundingClientRect().left ?? 0;
    setAlignRight(left + PANEL_WIDTH > window.innerWidth);
    setOpen(true);
    void load();
  }

  async function pick(group: ModelChoiceGroup, name: string) {
    setOpen(false);
    try {
      await invoke("llm_select_model", {
        endpoint: group.endpoint,
        url: group.url,
        model: name,
      });
      onSelected();
    } catch (error) {
      onError(String(error));
    }
  }

  const groups = choices?.groups ?? [];
  const nothing = !loading && choices !== null && groups.every((group) => !group.models.length);

  return (
    <div className="chat-model-wrap" ref={rootRef}>
      <button
        type="button"
        className="chat-tpl chat-model-button"
        title={model || "モデル未設定"}
        aria-label={`モデルの切り替え（使用中: ${model || "未設定"}）`}
        aria-expanded={open}
        disabled={disabled}
        onClick={toggle}
      >
        <span className="chat-model-name">{model || "モデル未設定"}</span>
        <span aria-hidden="true">▾</span>
      </button>
      {open ? (
        <div
          className={`chat-model-panel${alignRight ? " is-right" : ""}`}
          role="dialog"
          aria-label="モデルの切り替え"
        >
          {groups.map((group) => (
            <div key={group.endpoint} role="group" aria-label={serverLabel(group)}>
              {groups.length > 1 ? (
                <p className="chat-model-server">{serverLabel(group)}</p>
              ) : null}
              {group.models.map((name) => {
                const current =
                  group.endpoint === choices?.activeEndpoint && name === choices.activeModel;
                return (
                  <button
                    key={name}
                    type="button"
                    className="chat-model-option"
                    title={name}
                    aria-pressed={current}
                    onClick={() => void pick(group, name)}
                  >
                    <span aria-hidden="true">{current ? "✓" : ""}</span>
                    <span>{name}</span>
                  </button>
                );
              })}
            </div>
          ))}
          {loading ? <p className="chat-model-note">読み込み中…</p> : null}
          {nothing ? (
            <p className="chat-model-note">
              モデル一覧を取得できませんでした。設定の接続先を確認してください。
            </p>
          ) : null}
        </div>
      ) : null}
    </div>
  );
}
