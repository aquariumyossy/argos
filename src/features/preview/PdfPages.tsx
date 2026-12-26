import { useEffect, useLayoutEffect, useRef, useState, type RefObject } from "react";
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
  outputName,
  scrollRef,
  onError,
  page = null,
  scrollNonce = 0,
  quiet = false,
  onReady,
  marks = [],
}: {
  path: string;
  /** Bare name of a PDF in the output folder. When set, indexed-path preview is not used. */
  outputName?: string;
  scrollRef: RefObject<HTMLDivElement | null>;
  onError: (message: string) => void;
  /** 1-based PDF page to bring into view. Null stays at the top. */
  page?: number | null;
  /** Bumped on each open and match step so the same page scrolls again. */
  scrollNonce?: number;
  /** Hide the stack, including the loading line, until the parent reveals it. */
  quiet?: boolean;
  onReady?: () => void;
  marks?: { page: number; aiCorrected: boolean; skipReason: string }[];
}) {
  const [pages, setPages] = useState<PageSize[] | null>(null);
  const [urls, setUrls] = useState<(string | null)[]>([]);
  const gen = useRef<number[]>([]);
  const urlsRef = useRef<(string | null)[]>([]);
  const frameRef = useRef<HTMLDivElement>(null);
  const onErrorRef = useRef(onError);
  const onReadyRef = useRef(onReady);
  onErrorRef.current = onError;
  onReadyRef.current = onReady;
  urlsRef.current = urls;

  const [errors, setErrors] = useState<(string | null)[]>([]);
  const inflight = useRef<Map<number, number>>(new Map());
  const docGen = useRef(0);

  useEffect(() => {
    const mine = ++docGen.current;
    inflight.current = new Map();
    let cancelled = false;
    setPages(null);
    setUrls([]);
    setErrors([]);
    const infoCall = outputName
      ? invoke<PdfInfo>("output_pdf_preview_info", { name: outputName })
      : invoke<PdfInfo>("pdf_preview_info", { path });
    void infoCall
      .then((info) => {
        if (cancelled || docGen.current !== mine) return;
        const count = info.pageCount ?? info.pages?.length ?? 0;
        const sizes =
          info.pages && info.pages.length > 0
            ? info.pages
            : Array.from({ length: count }, () => ({ width: 1, height: 1.414 }));
        setPages(sizes);
        setUrls(sizes.map(() => null));
        setErrors(sizes.map(() => null));
        gen.current = sizes.map(() => 0);
      })
      .catch((err) => {
        if (cancelled || docGen.current !== mine) return;
        onErrorRef.current(pdfErrorText(err));
      });
    return () => {
      cancelled = true;
      inflight.current = new Map();
      if (!outputName) void invoke("pdf_preview_close", { path }).catch(() => {});
    };
  }, [path, outputName]);

  useLayoutEffect(() => {
    if (quiet || !pages || page == null || page < 1) return;
    const index = page - 1;
    const el = frameRef.current?.querySelector<HTMLElement>(
      `[data-pdf-page="${index}"]`,
    );
    el?.scrollIntoView?.({ block: "start", inline: "nearest" });
  }, [pages, page, scrollNonce, quiet]);

  const focusIndex =
    pages == null || pages.length === 0
      ? 0
      : Math.min(
          page != null && page >= 1 ? page - 1 : 0,
          pages.length - 1,
        );
  const focusRef = useRef(focusIndex);
  focusRef.current = focusIndex;

  useEffect(() => {
    if (!pages) return;
    if (pages.length === 0) {
      onReadyRef.current?.();
      return;
    }
    const index = focusIndex;
    if (urlsRef.current[index]) {
      onReadyRef.current?.();
      return;
    }
    if (inflight.current.has(index)) return;
    let cancelled = false;
    const token = (gen.current[index] ?? 0) + 1;
    const seenDoc = docGen.current;
    const flights = inflight.current;
    gen.current[index] = token;
    flights.set(index, token);
    const width = Math.round(
      Math.min(
        1600,
        (scrollRef.current?.clientWidth || 800) * (window.devicePixelRatio || 1),
      ),
    );
    const pageCall = outputName
      ? invoke<PageImage>("output_pdf_preview_page", {
          name: outputName,
          index,
          targetWidth: width,
        })
      : invoke<PageImage>("pdf_preview_page", {
          path,
          index,
          targetWidth: width,
        });
    void pageCall
      .then((img) => {
        if (flights.get(index) === token) flights.delete(index);
        if (cancelled || docGen.current !== seenDoc || gen.current[index] !== token) return;
        setUrls((prev) => {
          const next = prev.slice();
          next[index] = img.dataUrl;
          return next;
        });
        if (index === focusRef.current) onReadyRef.current?.();
      })
      .catch((err) => {
        if (flights.get(index) === token) flights.delete(index);
        if (cancelled || docGen.current !== seenDoc || gen.current[index] !== token) return;
        const message = pdfErrorText(err);
        setErrors((prev) => {
          const next = prev.slice();
          next[index] = message;
          return next;
        });
        });
    return () => {
      cancelled = true;
      if (flights.get(index) === token) flights.delete(index);
    };
  }, [pages, path, outputName, focusIndex, scrollRef]);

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
    const onScreen = new Set<number>();
    const drop = (index: number) => {
      gen.current[index] = (gen.current[index] ?? 0) + 1;
      live.delete(index);
      inflight.current.delete(index);
      setUrls((prev) => {
        if (!prev[index]) return prev;
        const next = prev.slice();
        next[index] = null;
        return next;
      });
    };
    const ensure = (index: number) => {
      live.add(index);
      if (urlsRef.current[index] || inflight.current.has(index)) return;
      const token = (gen.current[index] ?? 0) + 1;
      const seenDoc = docGen.current;
      const flights = inflight.current;
      gen.current[index] = token;
      flights.set(index, token);
      const width = Math.round(
        Math.min(1600, (host.clientWidth || 800) * (window.devicePixelRatio || 1)),
      );
      const pageCall = outputName
        ? invoke<PageImage>("output_pdf_preview_page", {
            name: outputName,
            index,
            targetWidth: width,
          })
        : invoke<PageImage>("pdf_preview_page", {
            path,
            index,
            targetWidth: width,
          });
      void pageCall
        .then((img) => {
          if (flights.get(index) === token) flights.delete(index);
          if (docGen.current !== seenDoc || gen.current[index] !== token) return;
          setErrors((prev) => {
            if (!prev[index]) return prev;
            const next = prev.slice();
            next[index] = null;
            return next;
          });
          setUrls((prev) => {
            const next = prev.slice();
            next[index] = img.dataUrl;
            return next;
          });
          if (index === focusRef.current) onReadyRef.current?.();
        })
        .catch((err) => {
          if (flights.get(index) === token) flights.delete(index);
          if (docGen.current !== seenDoc || gen.current[index] !== token) return;
          const message = pdfErrorText(err);
          setErrors((prev) => {
            const next = prev.slice();
            next[index] = message;
            return next;
          });
        });
    };
    const overlapsViewport = (el: HTMLElement) => {
      const view = root.getBoundingClientRect();
      const rect = el.getBoundingClientRect();
      return rect.bottom > view.top && rect.top < view.bottom;
    };
    const evictFar = () => {
      if (live.size <= MAX_LIVE_IMAGES) return;
      const view = root.getBoundingClientRect();
      const center = view.top + view.height / 2;
      const far = [...live]
        .filter((index) => !onScreen.has(index))
        .sort((a, b) => {
          const da = Math.abs(
            (nodes[a]?.getBoundingClientRect().top ?? 0) - center,
          );
          const db = Math.abs(
            (nodes[b]?.getBoundingClientRect().top ?? 0) - center,
          );
          return db - da;
        });
      while (live.size > MAX_LIVE_IMAGES) {
        const index = far.shift();
        if (index == null) break;
        drop(index);
      }
    };
    const observer = new IntersectionObserver(
      (entries) => {
        for (const entry of entries) {
          const index = Number((entry.target as HTMLElement).dataset.pdfPage);
          if (!Number.isFinite(index)) continue;
          const visible = overlapsViewport(entry.target as HTMLElement);
          if (visible) onScreen.add(index);
          else onScreen.delete(index);
          if (entry.isIntersecting) ensure(index);
          else if (!visible) drop(index);
        }
        evictFar();
      },
      { root, rootMargin: NEAR_MARGIN, threshold: 0.01 },
    );
    for (const node of nodes) observer.observe(node);
    return () => observer.disconnect();
  }, [pages, path, outputName, scrollRef, quiet]);

  if (quiet || !pages) {
    if (!pages && !quiet) return <div className="preview-empty">読み込み中…</div>;
    return null;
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
              {(marks ?? []).find((mark) => mark.page === index + 1)?.aiCorrected ? (
                <span className="ocr-mark">AI補正</span>
              ) : null}
              {(marks ?? []).find((mark) => mark.page === index + 1)?.skipReason ? (
                <span className="ocr-mark">
                  {(marks ?? []).find((mark) => mark.page === index + 1)?.skipReason}
                </span>
              ) : null}
            </div>
            <div className="pdf-page-frame" style={{ aspectRatio: ratio }}>
              {urls[index] ? (
                <img
                  className="pdf-page-img"
                  src={urls[index] ?? undefined}
                  alt={`${index + 1}ページ`}
                />
              ) : errors[index] ? (
                <div className="pdf-page-placeholder">{errors[index]}</div>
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
