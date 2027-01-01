import { useEffect, useMemo, useRef, useState } from "react";
import { BUNDLED_NOTE_TEMPLATES, type BundledNoteTemplate } from "./bundled/catalog";
import {
  formatBundledAddResult,
  formatFileImportResult,
  planBundledAdds,
  planFileImports,
  readImportFile,
} from "./importNotes";

type Mode = "bundled" | "files";

type Props = {
  existingTitles: string[];
  initialMode?: Mode;
  onClose: () => void;
  onCreateNote: (title: string, memo: string) => Promise<void>;
};

export default function NotesImportDialog({
  existingTitles,
  initialMode = "bundled",
  onClose,
  onCreateNote,
}: Props) {
  const [mode, setMode] = useState<Mode>(initialMode);
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [copyIds, setCopyIds] = useState<Set<string>>(new Set());
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState("");
  const fileRef = useRef<HTMLInputElement | null>(null);
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;

  useEffect(() => {
    const previous = document.activeElement as HTMLElement | null;
    // Capture phase, so Esc closes only this dialog and not the window behind it.
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || e.isComposing) return;
      e.preventDefault();
      e.stopImmediatePropagation();
      onCloseRef.current();
    };
    window.addEventListener("keydown", onKey, true);
    return () => {
      window.removeEventListener("keydown", onKey, true);
      if (previous?.isConnected) previous.focus();
    };
  }, []);

  const existing = useMemo(
    () => new Set(existingTitles.map((title) => title.trim()).filter(Boolean)),
    [existingTitles],
  );

  function toggle(id: string) {
    setSelected((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  }

  function toggleCopy(id: string) {
    setCopyIds((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  }

  async function addSelected() {
    const picked = BUNDLED_NOTE_TEMPLATES.filter((item) => selected.has(item.id));
    const plans = planBundledAdds(picked, existingTitles, copyIds);
    setBusy(true);
    setMessage("");
    try {
      let added = 0;
      let skipped = 0;
      for (const plan of plans) {
        if (plan.skip) {
          skipped += 1;
          continue;
        }
        await onCreateNote(plan.title, plan.memo);
        added += 1;
      }
      setMessage(formatBundledAddResult(added, skipped));
    } catch (err) {
      setMessage(String(err));
    } finally {
      setBusy(false);
    }
  }

  async function onFilesChosen(list: FileList | null) {
    if (!list || list.length === 0) return;
    setBusy(true);
    setMessage("");
    try {
      const files: { filename: string; text: string }[] = [];
      const rejected: { filename: string; reason: string }[] = [];
      for (const file of Array.from(list)) {
        const read = await readImportFile(file);
        if (!read.ok) {
          rejected.push({ filename: read.filename, reason: read.reason });
          continue;
        }
        files.push({ filename: read.filename, text: read.text });
      }
      const plans = planFileImports(files, existingTitles);
      let imported = 0;
      let skipped = 0;
      let empty = 0;
      for (const plan of plans) {
        if (plan.skip) {
          if (plan.reason === "空のファイル") empty += 1;
          else skipped += 1;
          continue;
        }
        await onCreateNote(plan.title, plan.memo);
        imported += 1;
      }
      setMessage(formatFileImportResult(imported, skipped, empty, rejected));
    } catch (err) {
      setMessage(String(err));
    } finally {
      setBusy(false);
      if (fileRef.current) fileRef.current.value = "";
    }
  }

  return (
    <div className="notes-import-overlay" role="presentation" onClick={onClose}>
      <div
        className="notes-import-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby="notes-import-title"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="notes-import-head">
          <h2 id="notes-import-title">
            {mode === "files" ? "ファイルを取り込む" : "ひな形から作る"}
          </h2>
          <button type="button" className="notes-btn btn btn-secondary" onClick={onClose}>
            閉じる
          </button>
        </div>
        <div className="notes-import-tabs" role="tablist">
          <button
            type="button"
            role="tab"
            aria-selected={mode === "bundled"}
            className={`${mode === "bundled" ? "notes-legal-toggle active" : "notes-legal-toggle"} btn btn-text`}
            onClick={() => setMode("bundled")}
          >
            同梱ひな形から追加
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={mode === "files"}
            className={`${mode === "files" ? "notes-legal-toggle active" : "notes-legal-toggle"} btn btn-text`}
            onClick={() => setMode("files")}
          >
            ファイルから取り込む
          </button>
        </div>
        {mode === "bundled" ? (
          <div className="notes-import-body">
            <div className="notes-import-actions">
              <button
                type="button"
                className="notes-btn btn btn-secondary"
                onClick={() => setSelected(new Set(BUNDLED_NOTE_TEMPLATES.map((item) => item.id)))}
              >
                すべて選択
              </button>
              <button type="button" className="notes-btn btn btn-secondary" onClick={() => setSelected(new Set())}>
                選択を解除
              </button>
            </div>
            <ul className="notes-import-list">
              {BUNDLED_NOTE_TEMPLATES.map((item) => (
                <TemplateRow
                  key={item.id}
                  item={item}
                  checked={selected.has(item.id)}
                  duplicate={existing.has(item.title)}
                  copy={copyIds.has(item.id)}
                  onToggle={() => toggle(item.id)}
                  onToggleCopy={() => toggleCopy(item.id)}
                />
              ))}
            </ul>
            <button
              type="button"
              className="notes-btn primary btn btn-primary"
              disabled={busy || selected.size === 0}
              onClick={() => void addSelected()}
            >
              選んだひな形を追加
            </button>
          </div>
        ) : (
          <div className="notes-import-body">
            <p>Markdown（.md）またはテキスト（.txt）を選びます。同じ題名のノートは上書きしません。</p>
            <input
              ref={fileRef}
              type="file"
              accept=".md,.txt,text/markdown,text/plain"
              multiple
              aria-label="取り込むファイル"
              onChange={(e) => void onFilesChosen(e.target.files)}
            />
          </div>
        )}
        {message ? <p className="notes-import-message">{message}</p> : null}
      </div>
    </div>
  );
}

function TemplateRow({
  item,
  checked,
  duplicate,
  copy,
  onToggle,
  onToggleCopy,
}: {
  item: BundledNoteTemplate;
  checked: boolean;
  duplicate: boolean;
  copy: boolean;
  onToggle: () => void;
  onToggleCopy: () => void;
}) {
  return (
    <li className="notes-import-item">
      <label>
        <input type="checkbox" checked={checked} onChange={onToggle} />
        <span className="notes-import-item-title">{item.title}</span>
      </label>
      <span className={item.kind === "html" ? "notes-import-badge html" : "notes-import-badge"}>
        {item.kind === "html" ? "HTMLひな形付き" : "手順ノート"}
      </span>
      {duplicate ? <span className="notes-import-badge dup">同名あり</span> : null}
      {duplicate && checked ? (
        <label className="notes-import-copy">
          <input type="checkbox" checked={copy} onChange={onToggleCopy} />
          別名で追加
        </label>
      ) : null}
      <p className="notes-import-desc">{item.description}</p>
    </li>
  );
}
