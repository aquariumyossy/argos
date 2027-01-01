import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

type ModelChoiceGroup = {
  endpoint: number;
  url: string;
  models: string[];
};

type ModelChoices = {
  activeEndpoint: number | null;
  activeModel: string;
  subagentEndpoint: number | null;
  subagentModel: string;
  groups: ModelChoiceGroup[];
};

type ModelSwitcherProps = {
  model: string;
  threadId: string | null;
  disabled: boolean;
  onSelected: () => void;
  onError: (message: string) => void;
};

type ModelTab = "main" | "sub";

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

function shortModelLabel(name: string): string {
  const trimmed = name.trim();
  if (trimmed.length <= 12) return trimmed;
  return `${trimmed.slice(0, 11)}…`;
}

export default function ModelSwitcher({
  model,
  threadId,
  disabled,
  onSelected,
  onError,
}: ModelSwitcherProps) {
  const [open, setOpen] = useState(false);
  const [tab, setTab] = useState<ModelTab>("main");
  const [choices, setChoices] = useState<ModelChoices | null>(null);
  const [subagentModel, setSubagentModel] = useState("");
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
    const args = threadId ? { threadId } : {};
    void invoke<ModelChoices>("llm_model_choices", { ...args, fetch: false })
      .then((next) => {
        setSubagentModel(
          next.subagentEndpoint == null ? "" : (next.subagentModel || "").trim(),
        );
      })
      .catch(() => {
        /* keep the last subagent label */
      });
  }, [model, threadId]);

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let cancelled = false;
    const args = threadId ? { threadId } : {};
    void listen("settings-updated", () => {
      void invoke<ModelChoices>("llm_model_choices", { ...args, fetch: false })
        .then((next) => {
          if (cancelled) return;
          setSubagentModel(
            next.subagentEndpoint == null ? "" : (next.subagentModel || "").trim(),
          );
        })
        .catch(() => {
          /* keep the last subagent label */
        });
    })
      .then((fn) => {
        if (cancelled) fn();
        else unlisten = fn;
      })
      .catch(() => {});
    return () => {
      cancelled = true;
      unlisten?.();
    };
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
        setSubagentModel(
          next.subagentEndpoint == null ? "" : (next.subagentModel || "").trim(),
        );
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
    setTab("main");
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

  async function pickSubagent(group: ModelChoiceGroup, name: string) {
    setOpen(false);
    try {
      await invoke("llm_select_subagent_model", {
        endpoint: group.endpoint,
        url: group.url,
        model: name,
      });
      setSubagentModel(name);
      onSelected();
    } catch (error) {
      onError(String(error));
    }
  }

  async function clearSubagent() {
    setOpen(false);
    try {
      await invoke("llm_clear_subagent");
      setSubagentModel("");
      onSelected();
    } catch (error) {
      onError(String(error));
    }
  }

  const groups = choices?.groups ?? [];
  const nothing = !loading && choices !== null && groups.every((group) => !group.models.length);
  const subagentOn = Boolean(subagentModel);
  const buttonLabel = subagentOn
    ? `モデルの切り替え（使用中: ${model || "未設定"}、サブ: ${subagentModel}）`
    : `モデルの切り替え（使用中: ${model || "未設定"}）`;

  return (
    <div className="chat-model-wrap" ref={rootRef}>
      <button
        type="button"
        className="chat-tpl chat-model-button btn btn-text"
        title={
          subagentOn
            ? `${model || "モデル未設定"}（サブ: ${subagentModel}）`
            : model || "モデル未設定"
        }
        aria-label={buttonLabel}
        aria-expanded={open}
        disabled={disabled}
        onClick={toggle}
      >
        <span className="chat-model-name">{model || "モデル未設定"}</span>
        {subagentOn ? (
          <span className="chat-model-sub" title={`サブ: ${subagentModel}`}>
            サブ {shortModelLabel(subagentModel)}
          </span>
        ) : null}
        <span aria-hidden="true">▾</span>
      </button>
      {open ? (
        <div
          className={`chat-model-panel${alignRight ? " is-right" : ""}`}
          role="dialog"
          aria-label="モデルの切り替え"
        >
          <div className="chat-model-tabs" role="tablist" aria-label="メインとサブ">
            <button
              type="button"
              role="tab"
              className={`chat-model-tab${tab === "main" ? " is-on" : ""} btn btn-secondary`}
              aria-selected={tab === "main"}
              onClick={() => setTab("main")}
            >
              メイン
            </button>
            <span className="chat-model-tab-sep" aria-hidden="true">
              ｜
            </span>
            <button
              type="button"
              role="tab"
              className={`chat-model-tab${tab === "sub" ? " is-on" : ""} btn btn-secondary`}
              aria-selected={tab === "sub"}
              onClick={() => setTab("sub")}
            >
              サブ
            </button>
          </div>
          {tab === "sub" ? (
            <>
              <p className="chat-model-note">調査や文書作業を別モデルへ分担します</p>
              <button
                type="button"
                className="chat-model-option btn btn-secondary"
                aria-pressed={choices?.subagentEndpoint == null}
                onClick={() => void clearSubagent()}
              >
                <span aria-hidden="true">{choices?.subagentEndpoint == null ? "✓" : ""}</span>
                <span>使わない</span>
              </button>
            </>
          ) : null}
          {groups.map((group) => (
            <div key={group.endpoint} role="group" aria-label={serverLabel(group)}>
              {groups.length > 1 ? (
                <p className="chat-model-server">{serverLabel(group)}</p>
              ) : null}
              {group.models.map((name) => {
                const current =
                  tab === "main"
                    ? group.endpoint === choices?.activeEndpoint && name === choices.activeModel
                    : group.endpoint === choices?.subagentEndpoint &&
                      name === choices.subagentModel;
                return (
                  <button
                    key={`${tab}-${name}`}
                    type="button"
                    className="chat-model-option btn btn-secondary"
                    title={name}
                    aria-pressed={current}
                    onClick={() =>
                      void (tab === "main" ? pick(group, name) : pickSubagent(group, name))
                    }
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
