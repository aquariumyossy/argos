import { StrictMode } from "react";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { AssistantBody } from "./AssistantBody";
import { headingSections } from "./answerSections";
import { OPEN_IN_PANE_LABEL } from "./chatBlockPane";

vi.mock("mermaid", () => ({
  default: {
    initialize: () => {},
    render: async () => ({ svg: "<svg></svg>" }),
  },
}));

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

function withLength(body: string, length: number): string {
  if (body.length > length) {
    throw new Error(`body is ${body.length} chars, wanted at most ${length}`);
  }
  return body + "あ".repeat(length - body.length);
}

function renderAnswer(
  text: string,
  options?: {
    streaming?: boolean;
    onCopy?: (text: string) => void;
    onOpenInPane?: (snippet: { kind: string }) => void;
    onCite?: (n: number) => void;
    onChoice?: (text: string) => void;
  },
) {
  const onCite = options?.onCite ?? vi.fn();
  const onChoice = options?.onChoice ?? vi.fn();
  const view = render(
    <AssistantBody
      text={text}
      citeNos={new Set([1])}
      onCite={onCite}
      onChoice={onChoice}
      streaming={options?.streaming}
      onCopy={options?.onCopy}
      onOpenInPane={options?.onOpenInPane}
    />,
  );
  return { ...view, onCite, onChoice };
}

const richAnswer = withLength(
  `冒頭の結論です。

## 検討
検討の本文です。

| 項目 | 内容 |
| --- | --- |
| 甲 | 乙 [1] |

\`\`\`
const n = 1;
\`\`\`

\`\`\`mermaid
flowchart LR
  A --> B
\`\`\`

## 選択
選択の本文は隠す。

\`\`\`choices
甲案
乙案
\`\`\`
`,
  400,
);

describe("AssistantBody full answers", () => {
  it("shows a long headed answer in full, without fold controls", () => {
    const { onChoice } = renderAnswer(richAnswer, { onCopy: () => {} });
    expect(screen.getByText(/冒頭の結論です/)).toBeTruthy();
    expect(screen.getByText(/検討の本文です/)).toBeTruthy();
    expect(screen.getByRole("table")).toBeTruthy();
    expect(screen.getByText(/const n = 1/)).toBeTruthy();
    expect(document.querySelector(".chat-mermaid")).not.toBeNull();
    expect(screen.getByText(/選択の本文は隠す/)).toBeTruthy();
    expect(screen.getByRole("button", { name: "甲案" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "すべて開く" })).toBeNull();
    expect(screen.queryByRole("button", { name: "すべてたたむ" })).toBeNull();
    expect(screen.queryByRole("button", { name: "検討 開く" })).toBeNull();
    expect(screen.queryByRole("button", { name: "検討 たたむ" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "甲案" }));
    expect(onChoice).toHaveBeenCalledWith("甲案");
  });

  it("keeps citations working on a fully expanded table", () => {
    const { onCite } = renderAnswer(richAnswer);
    fireEvent.click(screen.getByRole("button", { name: "[1]" }));
    expect(onCite).toHaveBeenCalledWith(1);
  });

  it("keeps the same full text while streaming and after the answer finishes", () => {
    vi.useFakeTimers();
    const { rerender, onCite, onChoice } = renderAnswer(richAnswer, { streaming: true });
    expect(screen.getByText(/検討の本文です/)).toBeTruthy();
    expect(screen.getByText(/選択の本文は隠す/)).toBeTruthy();
    rerender(
      <AssistantBody
        text={richAnswer}
        citeNos={new Set([1])}
        onCite={onCite}
        onChoice={onChoice}
        streaming={false}
      />,
    );
    expect(screen.getByText(/検討の本文です/)).toBeTruthy();
    expect(screen.getByText(/選択の本文は隠す/)).toBeTruthy();
    expect(screen.queryByRole("button", { name: "すべて開く" })).toBeNull();
  });
});

describe("heading copy buttons on a long answer", () => {
  const headings = ["検討", "根拠", "結論"];

  function renderLongAnswer() {
    render(
      <StrictMode>
        <AssistantBody
          text={withLength(
            `## 検討
検討の本文です。

## 根拠
根拠の本文です。

## 結論
結論の本文です。
`,
            400,
          )}
          citeNos={new Set()}
          onCite={() => {}}
          onChoice={() => {}}
          onCopy={() => {}}
        />
      </StrictMode>,
    );
  }

  it("keeps every heading copy on a fully expanded answer", () => {
    renderLongAnswer();
    for (const title of headings) {
      expect(screen.getByRole("button", { name: `${title}をコピー` })).toBeTruthy();
    }
    expect(screen.getByText(/検討の本文です/)).toBeTruthy();
    expect(screen.getByText(/根拠の本文です/)).toBeTruthy();
    expect(screen.getByText(/結論の本文です/)).toBeTruthy();
    expect(screen.queryByRole("button", { name: "すべて開く" })).toBeNull();
  });
});

describe("heading copy buttons with a nested heading", () => {
  const answer = withLength(
    `## 結論
### 要点
要点の本文です。

## 根拠
### 詳細
詳細の本文です。

## 補足
補足の本文です。
`,
    400,
  );

  it("copies nested and parent heading sections", () => {
    const onCopy = vi.fn();
    renderAnswer(answer, { onCopy });
    expect(screen.getByText(/要点の本文です/)).toBeTruthy();
    expect(screen.getByText(/詳細の本文です/)).toBeTruthy();
    expect(screen.getByRole("button", { name: "要点をコピー" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "詳細をコピー" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "要点をコピー" }));
    expect(onCopy).toHaveBeenCalledWith("### 要点\n要点の本文です。");
    fireEvent.click(screen.getByRole("button", { name: "詳細をコピー" }));
    expect(onCopy).toHaveBeenCalledWith("### 詳細\n詳細の本文です。");
    fireEvent.click(screen.getByRole("button", { name: "根拠をコピー" }));
    const grounds = onCopy.mock.calls[onCopy.mock.calls.length - 1]?.[0] as string;
    expect(grounds).toContain("### 詳細");
    expect(grounds).toContain("詳細の本文です。");
    expect(grounds).not.toContain("要点の本文です。");
    fireEvent.click(screen.getByRole("button", { name: "結論をコピー" }));
    const conclusion = onCopy.mock.calls[onCopy.mock.calls.length - 1]?.[0] as string;
    expect(conclusion).toContain("### 要点");
    expect(conclusion).toContain("要点の本文です。");
    expect(conclusion).not.toContain("## 根拠");
  });
});

describe("heading copy buttons after a leading title", () => {
  const answer = withLength(
    `# 回答

## 結論
### 要点
要点の本文です。

## 根拠
根拠の本文です。

## 補足
補足の本文です。
`,
    400,
  );

  it("keeps section copy buttons when the answer starts with one title", () => {
    const onCopy = vi.fn();
    renderAnswer(answer, { onCopy });
    expect(screen.getByRole("heading", { name: "回答" })).toBeTruthy();
    expect(screen.getByText(/要点の本文です/)).toBeTruthy();
    expect(screen.getByText(/根拠の本文です/)).toBeTruthy();
    expect(screen.getByRole("button", { name: "回答をコピー" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "要点をコピー" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "回答をコピー" }));
    const title = onCopy.mock.calls[onCopy.mock.calls.length - 1]?.[0] as string;
    expect(title.startsWith("# 回答")).toBe(true);
    expect(title).toContain("## 結論");
    expect(title).toContain("## 根拠");
    expect(title).toContain("## 補足");
    fireEvent.click(screen.getByRole("button", { name: "要点をコピー" }));
    expect(onCopy).toHaveBeenCalledWith("### 要点\n要点の本文です。");
    fireEvent.click(screen.getByRole("button", { name: "結論をコピー" }));
    const conclusion = onCopy.mock.calls[onCopy.mock.calls.length - 1]?.[0] as string;
    expect(conclusion).toContain("### 要点");
    expect(conclusion).toContain("要点の本文です。");
    expect(conclusion).not.toContain("## 根拠");
    expect(conclusion).not.toContain("# 回答");
  });
});

describe("heading sections for copy", () => {
  it("copies each heading through the next same-or-higher heading and ignores fences", () => {
    const sections = headingSections(`# 回答
結論です。

## 検討
検討本文
### 細目
細目の本文

\`\`\`
# これは見出しではない
\`\`\`

## 根拠
根拠本文
`);
    expect(sections.map((section) => section.title)).toEqual(["回答", "検討", "細目", "根拠"]);
    expect(sections[0]?.markdown).toContain("## 検討");
    expect(sections[0]?.markdown).toContain("## 根拠");
    expect(sections[1]?.markdown).toContain("### 細目");
    expect(sections[1]?.markdown).not.toContain("## 根拠");
    expect(sections[2]?.markdown).toContain("細目の本文");
    expect(sections[2]?.markdown).toContain("# これは見出しではない");
    expect(sections[3]?.markdown).toBe("## 根拠\n根拠本文");
  });
});

describe("copy controls on an answer", () => {
  it("copies a heading section and a code block", () => {
    const onCopy = vi.fn();
    renderAnswer("## 結論\n解除できます。\n\n```ts\nprint(1)\n```\n", { onCopy });
    fireEvent.click(screen.getByRole("button", { name: "結論をコピー" }));
    expect(onCopy).toHaveBeenCalledWith("## 結論\n解除できます。\n\n```ts\nprint(1)\n```");
    fireEvent.click(screen.getByRole("button", { name: "tsのコードをコピー" }));
    expect(onCopy).toHaveBeenCalledWith("print(1)");
  });
});

describe("streaming caret", () => {
  it("places the caret at the end of the centered answer text", () => {
    render(
      <AssistantBody
        text="生成中の本文です。"
        citeNos={new Set()}
        onCite={() => {}}
        onChoice={() => {}}
        onCopy={() => {}}
        streaming
        showCaret
      />,
    );
    const caret = document.querySelector(".chat-caret");
    expect(caret).toBeTruthy();
    expect(caret?.parentElement?.tagName).toBe("P");
    expect(caret?.parentElement?.textContent).toContain("生成中の本文です。");
    expect(caret?.closest(".chat-msg-body")?.lastElementChild).not.toBe(caret);
  });

  it("keeps the caret on the heading when the next streamed chunk is only whitespace", () => {
    for (const text of ["## 見出し\n", "## 見出し\n\n", "## 見出し\n   "]) {
      const { unmount } = render(
        <AssistantBody
          text={text}
          citeNos={new Set()}
          onCite={() => {}}
          onChoice={() => {}}
          onCopy={() => {}}
          streaming
          showCaret
        />,
      );
      const caret = document.querySelector(".chat-caret");
      expect(caret).toBeTruthy();
      expect(caret?.parentElement?.tagName).toBe("H2");
      expect(caret?.parentElement?.textContent).toContain("見出し");
      unmount();
    }
  });

  it("places the caret at the end of lists and quotes", () => {
    const cases = [
      { text: "- 項目1\n\n- 項目2の途中", parent: "P", snippet: "項目2の途中" },
      { text: "- 親1\n  - 子1\n- 親2の途中", parent: "LI", snippet: "親2の途中" },
      { text: "> 引用の本文です。", parent: "P", snippet: "引用の本文です。" },
    ];
    for (const sample of cases) {
      const { unmount } = render(
        <AssistantBody
          text={sample.text}
          citeNos={new Set()}
          onCite={() => {}}
          onChoice={() => {}}
          onCopy={() => {}}
          streaming
          showCaret
        />,
      );
      const caret = document.querySelector(".chat-caret");
      expect(caret?.parentElement?.tagName).toBe(sample.parent);
      expect(caret?.parentElement?.textContent).toContain(sample.snippet);
      unmount();
    }
  });
});

describe("open tables and code in the right pane", () => {
  const sample = `比較です。

| 項目 | 内容 |
| --- | --- |
| 甲 | 乙 |

\`\`\`ts
print(1)
\`\`\`
`;

  it("opens a table or code block from the frame button, and ignores body clicks", () => {
    const onOpenInPane = vi.fn();
    const onCopy = vi.fn();
    renderAnswer(sample, { onCopy, onOpenInPane });
    const openButtons = screen.getAllByRole("button", { name: OPEN_IN_PANE_LABEL });
    expect(openButtons).toHaveLength(2);
    expect(screen.getByRole("button", { name: "tsのコードをコピー" })).toBeTruthy();

    fireEvent.click(screen.getByRole("cell", { name: "甲" }));
    fireEvent.click(screen.getByText("print(1)"));
    expect(onOpenInPane).not.toHaveBeenCalled();

    fireEvent.click(openButtons[0]!);
    expect(onOpenInPane).toHaveBeenCalledTimes(1);
    const tableSnippet = onOpenInPane.mock.calls[0]?.[0] as { kind: string; html: string };
    expect(tableSnippet.kind).toBe("table");
    expect(tableSnippet.html).toContain("<table");
    expect(tableSnippet.html).toContain("甲");
    expect(tableSnippet.html).not.toContain("colgroup");
    expect(tableSnippet.html).not.toContain("table-layout");
    expect(tableSnippet.html).not.toContain("md-col-resizer");

    fireEvent.click(openButtons[1]!);
    expect(onOpenInPane).toHaveBeenLastCalledWith({
      kind: "code",
      text: "print(1)",
      lang: "ts",
    });

    fireEvent.click(screen.getByRole("button", { name: "tsのコードをコピー" }));
    expect(onCopy).toHaveBeenCalledWith("print(1)");
  });
});
