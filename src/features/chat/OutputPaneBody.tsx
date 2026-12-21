import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { OfficeLayout } from "../preview/OfficeLayout";
import type { OfficePreview } from "../preview/officePreview";
import { PdfPages } from "../preview/PdfPages";
import "../preview/preview.css";
import type { OfficeCardFile } from "./officeCards";
import { htmlPreviewSrc } from "./htmlPreviewPolicy";

function invokeMessage(err: unknown): string {
  if (err instanceof Error && err.message) return err.message;
  if (typeof err === "string" && err.trim()) return err;
  if (err && typeof err === "object" && "message" in err) {
    const message = String((err as { message: unknown }).message ?? "").trim();
    if (message) return message;
  }
  return "プレビューを表示できません。";
}

export function OutputPaneBody({ file }: { file: OfficeCardFile }) {
  if (file.kind === "html") return <OutputHtmlFrame name={file.name} />;
  if (file.kind === "pdf") return <OutputPdfBody name={file.name} />;
  if (file.kind === "png" || file.kind === "jpeg") return <OutputImageBody name={file.name} />;
  return <OutputOfficeBody name={file.name} />;
}

function OutputHtmlFrame({ name }: { name: string }) {
  const windows =
    typeof navigator !== "undefined" && /Windows/i.test(navigator.userAgent);
  return (
    // Unsandboxed so the shell keeps the htmlpreview origin. Its response CSP
    // frame-src 'self' then limits the inner frame.
    <iframe
      className="chat-preview-html"
      title={`${name} のプレビュー`}
      referrerPolicy="no-referrer"
      src={htmlPreviewSrc(name, windows)}
    />
  );
}

function OutputPdfBody({ name }: { name: string }) {
  const scrollRef = useRef<HTMLDivElement>(null);
  const [message, setMessage] = useState("");

  useEffect(() => {
    setMessage("");
  }, [name]);

  return (
    <div className="chat-preview-office" ref={scrollRef}>
      {message ? <p className="chat-preview-status">{message}</p> : null}
      <PdfPages
        key={name}
        path=""
        outputName={name}
        scrollRef={scrollRef}
        onError={setMessage}
        onReady={() => setMessage("")}
      />
    </div>
  );
}

function OutputImageBody({ name }: { name: string }) {
  const [url, setUrl] = useState("");
  const [phase, setPhase] = useState<"loading" | "ready" | "error">("loading");
  const [message, setMessage] = useState("");

  useEffect(() => {
    let cancelled = false;
    setPhase("loading");
    setUrl("");
    setMessage("");
    void invoke<{ mime: string; dataUrl: string }>("output_image_preview", { name })
      .then((next) => {
        if (cancelled) return;
        if (!next?.dataUrl) {
          setPhase("error");
          setMessage("プレビューを表示できません。");
          return;
        }
        setUrl(next.dataUrl);
        setPhase("ready");
      })
      .catch((err) => {
        if (cancelled) return;
        setPhase("error");
        setMessage(invokeMessage(err));
      });
    return () => {
      cancelled = true;
    };
  }, [name]);

  if (phase === "loading") {
    return <p className="chat-preview-status">読み込み中…</p>;
  }
  if (phase === "error" || !url) {
    return <p className="chat-preview-status">{message || "プレビューを表示できません。"}</p>;
  }
  return (
    <div className="chat-preview-office">
      <img className="chat-preview-image" alt={`${name} のプレビュー`} src={url} />
    </div>
  );
}

function OutputOfficeBody({ name }: { name: string }) {
  const [doc, setDoc] = useState<OfficePreview | null>(null);
  const [phase, setPhase] = useState<"loading" | "ready" | "error">("loading");
  const [message, setMessage] = useState("");
  const [sheet, setSheet] = useState(0);

  useEffect(() => {
    let cancelled = false;
    setPhase("loading");
    setDoc(null);
    setMessage("");
    setSheet(0);
    void invoke<OfficePreview>("output_office_layout_preview", { name })
      .then((next) => {
        if (cancelled) return;
        if (!next || (next.kind !== "docx" && next.kind !== "xlsx")) {
          setPhase("error");
          setMessage("プレビューを表示できません。");
          return;
        }
        setDoc(next);
        setPhase("ready");
      })
      .catch((err) => {
        if (cancelled) return;
        setDoc(null);
        setPhase("error");
        setMessage(invokeMessage(err));
      });
    return () => {
      cancelled = true;
    };
  }, [name]);

  if (phase === "loading") {
    return <p className="chat-preview-status">読み込み中…</p>;
  }
  if (phase === "error" || !doc) {
    return <p className="chat-preview-status">{message || "プレビューを表示できません。"}</p>;
  }
  return (
    <div className="chat-preview-office">
      {doc.limitNotice ? <p className="preview-excerpt-note">{doc.limitNotice}</p> : null}
      <OfficeLayout doc={doc} query="" sheetIndex={sheet} onSheetIndex={setSheet} />
    </div>
  );
}
