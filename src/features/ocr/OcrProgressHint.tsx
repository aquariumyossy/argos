import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { ocrProgressLabel, ocrProgressVisible, type OcrProgressStatus } from "./ocrProgress";
import "./ocrProgressHint.css";

type OcrStatusPayload = OcrProgressStatus & {
  engine?: string;
};

export default function OcrProgressHint() {
  const [status, setStatus] = useState<OcrProgressStatus | null>(null);

  const refresh = useCallback(async () => {
    try {
      const next = await invoke<OcrStatusPayload>("ocr_status");
      if (!next || typeof next.total !== "number") {
        setStatus(null);
        return;
      }
      setStatus({
        current: Number(next.current) || 0,
        total: Number(next.total) || 0,
        paused: next.paused === true,
      });
    } catch {
      setStatus(null);
    }
  }, []);

  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    void refresh();
    void listen("ocr-progress", () => {
      if (!disposed) void refresh();
    }).then((fn) => {
      if (disposed) fn();
      else unlisten = fn;
    });
    const timer = window.setInterval(() => {
      void refresh();
    }, 2000);
    return () => {
      disposed = true;
      unlisten?.();
      window.clearInterval(timer);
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
