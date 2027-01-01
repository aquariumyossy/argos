export type OcrProgressStatus = {
  current: number;
  total: number;
  paused: boolean;
};

/** Same condition the folder settings use for 「OCR中 n/m」. */
export function ocrProgressVisible(status: OcrProgressStatus | null | undefined): boolean {
  if (!status) return false;
  return status.total > 0 && (status.current < status.total || status.paused);
}

export function ocrProgressLabel(status: OcrProgressStatus): string {
  const base = `OCR中 ${status.current}/${status.total}`;
  return status.paused ? `${base}（一時停止）` : base;
}
