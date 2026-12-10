import { useEffect, useRef, useState, type RefObject } from "react";
import { invoke } from "@tauri-apps/api/core";

type PageSize = { width: number; height: number };

type PdfInfo = {
  pageCount: number;
  pages: PageSize[];
};

type PageImage = {
  mime: string;
  dataUrl: string;
};

const NEAR_MARGIN = "800px 0px";
const MAX_LIVE_IMAGES = 6;

/**
 * Stacked page images for a local PDF. Only pages near the viewport are rendered,
 * and images that scroll away are dropped.
 */
export function PdfPages({
  path,
  scrollRef,
  onError,
}: {
  path: string;
  scrollRef: RefObject<HTMLDivElement | null>;
  onError: (message: string) => void;
}) {
  const [pages, setPages] = useState<PageSize[] | null>(null);
  const [urls, setUrls] = useState<(string | null)[]>([]);
  const gen = useRef<number[]>([]);
  const urlsRef = useRef<(string | null)[]>([]);
  const frameRef = useRef<HTMLDivElement>(null);
  const onErrorRef = useRef(onError);
  onErrorRef.current = onError;
  urlsRef.current = urls;

  useEffect(() => {
    let cancelled = false;
    setPages(null);
    setUrls([]);
    void invoke<PdfInfo>("pdf_preview_info", { path })
      .then((info) => {
        if (cancelled) return;
        const sizes = info.pages ?? [];
        setPages(sizes);
        setUrls(sizes.map(() => null));
        gen.current = sizes.map(() => 0);
      })
      .catch((err) => {
        if (cancelled) return;
        onErrorRef.current(pdfErrorText(err));
      });
    return () => {
      cancelled = true;
    };
  }, [path]);

  useEffect(() => {
    const root = scrollRef.current;
    const host = frameRef.current;
    if (!root || !host || !pages) return;
    const nodes = Array.from(
      host.querySelectorAll<HTMLElement>("[data-pdf-page]"),
    );
    if (nodes.length === 0 || typeof IntersectionObserver === "undefined") {
      return;
    }
    const live = new Set<number>();
    const drop = (index: number) => {
      gen.current[index] = (gen.current[index] ?? 0) + 1;
      live.delete(index);
      setUrls((prev) => {
        if (!prev[index]) return prev;
        const next = prev.slice();
        next[index] = null;
        return next;
      });
    };
    const ensure = (index: number) => {
      if (urlsRef.current[index]) {
        live.add(index);
        return;
      }
      const token = (gen.current[index] ?? 0) + 1;
      gen.current[index] = token;
      live.add(index);
      const width = Math.round(
        Math.min(1600, (host.clientWidth || 800) * (window.devicePixelRatio || 1)),
      );
      void invoke<PageImage>("pdf_preview_page", {
        path,
        index,
        targetWidth: width,
      })
        .then((img) => {
          if (gen.current[index] !== token) return;
          setUrls((prev) => {
            const next = prev.slice();
            next[index] = img.dataUrl;
            return next;
          });
        })
        .catch((err) => {
          if (gen.current[index] !== token) return;
          onErrorRef.current(pdfErrorText(err));
        });
    };
    const observer = new IntersectionObserver(
      (entries) => {
        for (const entry of entries) {
          const index = Number((entry.target as HTMLElement).dataset.pdfPage);
          if (!Number.isFinite(index)) continue;
          if (entry.isIntersecting) ensure(index);
          else drop(index);
        }
        if (live.size > MAX_LIVE_IMAGES) {
          const extra = [...live].slice(0, live.size - MAX_LIVE_IMAGES);
          for (const index of extra) drop(index);
        }
      },
      { root, rootMargin: NEAR_MARGIN, threshold: 0.01 },
    );
    for (const node of nodes) observer.observe(node);
    return () => observer.disconnect();
  }, [pages, path, scrollRef]);

  if (!pages) {
    return <div className="preview-empty">読み込み中…</div>;
  }
  if (pages.length === 0) {
    return <div className="preview-empty">ページがありません</div>;
  }
  return (
    <div className="pdf-pages" ref={frameRef}>
      {pages.map((page, index) => {
        const ratio =
          page.width > 0 && page.height > 0
            ? `${page.width} / ${page.height}`
            : "1 / 1.414";
        return (
          <section key={index} className="pdf-page" data-pdf-page={index}>
            <div className="pdf-page-label">
              {index + 1} / {pages.length}
            </div>
            <div className="pdf-page-frame" style={{ aspectRatio: ratio }}>
              {urls[index] ? (
                <img
                  className="pdf-page-img"
                  src={urls[index] ?? undefined}
                  alt={`${index + 1}ページ`}
                />
              ) : (
                <div className="pdf-page-placeholder" />
              )}
            </div>
          </section>
        );
      })}
    </div>
  );
}

function pdfErrorText(err: unknown): string {
  const text = String(err ?? "").trim();
  if (!text || text === "[object Object]") {
    return "PDFのページを表示できませんでした";
  }
  return text.length > 80 ? "PDFのページを表示できませんでした" : text;
}
