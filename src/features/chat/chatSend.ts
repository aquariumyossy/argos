export type SendSource = "draft" | "resend";

/** Enter in the composer while this thread is generating queues an instruction. */
export function shouldSteer(generatingOnThisThread: boolean, source: SendSource): boolean {
  return generatingOnThisThread && source === "draft";
}

/**
 * 再送 of the prompt already at the end of the thread reuses that row.
 * A different earlier prompt is a new turn, so it is not reused.
 */
export function shouldReusePrompt(
  source: SendSource,
  text: string,
  messages: readonly { role: string; content: string }[],
): boolean {
  if (source !== "resend") return false;
  const trimmed = text.trim();
  if (!trimmed) return false;
  for (let index = messages.length - 1; index >= 0; index -= 1) {
    const message = messages[index];
    if (message?.role !== "user") continue;
    return message.content.trim() === trimmed;
  }
  return false;
}
