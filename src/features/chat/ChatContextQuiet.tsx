import { useState } from "react";
import { contextMeterLabel } from "./contextEstimate";

type ThinkingBudgetStatus = {
  state: string;
  tokens?: number | null;
};

function thinkingBudgetLabel(status: ThinkingBudgetStatus): string {
  if (status.state === "set" && typeof status.tokens === "number" && status.tokens > 0) {
    return `思考の上限 ${status.tokens.toLocaleString()} トークン`;
  }
  if (status.state === "unset") return "思考の上限は未設定";
  return "思考の上限は未確認";
}

type Props = {
  used: number | null;
  limit: number;
  nearBudget: boolean;
  thinkingBudget: ThinkingBudgetStatus;
};

export function ChatContextQuiet({ used, limit, nearBudget, thinkingBudget }: Props) {
  const [open, setOpen] = useState(false);
  const meter = contextMeterLabel(used, limit);
  const thinking = thinkingBudgetLabel(thinkingBudget);
  const title = `${meter}。${thinking}。この会話を送るときの目安です。上限を超えると古いやり取りから落ちます。`;
  const showDetail = open || nearBudget;
  return (
    <span className="chat-context-meter">
      <button
        type="button"
        className={nearBudget ? "chat-context-quiet warn" : "chat-context-quiet"}
        title={title}
        aria-expanded={showDetail}
        aria-label={`コンテキストの目安 ${meter}`}
        onClick={() => setOpen((value) => !value)}
      >
        {meter}
      </button>
      {showDetail ? (
        <span className="chat-context-detail">
          <span className={nearBudget ? "chat-char-meter warn" : "chat-char-meter"}>{meter}</span>
          <span className="chat-thinking-budget">{thinking}</span>
          {nearBudget ? (
            <span className="chat-char-meter warn">
              上限に近いので、新しい会話に切り替えてください。
            </span>
          ) : null}
        </span>
      ) : null}
    </span>
  );
}
