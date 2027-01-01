import { useEffect, useState } from "react";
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
    running: undefined,
  };
}

export default function OcrProgressHint() {
  const [status, setStatus] = useState<OcrProgressStatus | null>(null);

  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;

    const refresh = async () => {
      try {
        const next = await invoke<OcrStatusPayload>("ocr_status");
        if (disposed) return;
        setStatus(statusFromPayload(next));
      } catch {
        if (disposed) return;
        setStatus(null);
      }
    };

    void refresh();
    void listen<OcrProgressEvent>("ocr-progress", (event) => {
      if (disposed) return;
      const payload = event.payload ?? {};
      if (payload.refresh === true) {
        void refresh();
        return;
      }
      if (typeof payload.total !== "number") return;
      const current = Number(payload.current) || 0;
      const total = Number(payload.total) || 0;
      const paused = payload.paused === true;
      const running = payload.running === true;
      setStatus((prev) => ({
        current,
        total,
        paused,
        running,
        holdMessage: running ? "" : (prev?.holdMessage ?? ""),
      }));
      if (!running && !paused && current < total) {
        void refresh();
      }
    }).then((fn) => {
      if (disposed) fn();
      else unlisten = fn;
    });
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, []);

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
