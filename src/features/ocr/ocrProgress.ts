export type OcrProgressStatus = {
  current: number;
  total: number;
  paused: boolean;
  holdMessage?: string;
  running?: boolean;
};

/** Show the quiet hint only while OCR is actually reading. */
export function ocrProgressVisible(status: OcrProgressStatus | null | undefined): boolean {
  if (!status) return false;
  const holdMessage = (status.holdMessage ?? "").trim();
  return (
    !status.paused &&
    !holdMessage &&
    status.current < status.total &&
    status.running !== false
  );
}

export function ocrProgressLabel(status: OcrProgressStatus): string {
  return `OCR中 ${status.current}/${status.total}`;
}
