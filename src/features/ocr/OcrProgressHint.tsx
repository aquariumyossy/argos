import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { ocrProgressLabel, ocrProgressVisible, type OcrProgressStatus } from "./ocrProgress";
import "./ocrProgressHint.css";

type OcrStatusPayload = OcrProgressStatus & {
  engine?: string;
  holdMessage?: string;
};

type OcrProgressEvent = {
  current?: number;
  total?: number;
  paused?: boolean;
  running?: boolean;
  path?: string;
  refresh?: boolean;
};

function statusFromPayload(next: OcrStatusPayload | null | undefined): OcrProgressStatus | null {
  if (!next || typeof next.total !== "number") return null;
  return {
    current: Number(next.current) || 0,
    total: Number(next.total) || 0,
    paused: next.paused === true,
    holdMessage: typeof next.holdMessage === "string" ? next.holdMessage : "",
  };
}

export default function OcrProgressHint() {
  const [status, setStatus] = useState<OcrProgressStatus | null>(null);
  const disposedRef = useRef(false);

  const refresh = useCallback(async () => {
    try {
      const next = await invoke<OcrStatusPayload>("ocr_status");
      if (disposedRef.current) return;
      setStatus(statusFromPayload(next));
    } catch {
      if (disposedRef.current) return;
      setStatus(null);
    }
  }, []);

  useEffect(() => {
    disposedRef.current = false;
    let unlisten: (() => void) | undefined;
    void refresh();
    void listen<OcrProgressEvent>("ocr-progress", (event) => {
      if (disposedRef.current) return;
      const payload = event.payload ?? {};
      if (payload.refresh === true) {
        void refresh();
        return;
      }
      if (typeof payload.total !== "number") return;
      setStatus((prev) => ({
        current: Number(payload.current) || 0,
        total: Number(payload.total) || 0,
        paused: payload.paused === true,
        holdMessage: prev?.holdMessage ?? "",
      }));
    }).then((fn) => {
      if (disposedRef.current) fn();
      else unlisten = fn;
    });
    return () => {
      disposedRef.current = true;
      unlisten?.();
    };
  }, [refresh]);

  if (!ocrProgressVisible(status) || !status) return null;

  const label = ocrProgressLabel(status);
  return (
    <div className="ocr-progress-hint-wrap">
      <button
        type="button"
        className="ocr-progress-hint"
        title="フォルダ設定のスキャン文書の読み取りへ"
        aria-label={`${label}。フォルダ設定を開く`}
        onClick={() => {
          void invoke("show_settings_window", { tab: "folders" });
        }}
      >
        {label}
      </button>
    </div>
  );
}
