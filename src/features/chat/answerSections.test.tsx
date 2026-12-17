import { StrictMode } from "react";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { AssistantBody } from "./AssistantBody";
import {
  ANSWER_DISCLOSURE_ATTR,
  headingSections,
  planLongAnswer,
  type LongAnswerPlan,
  type SectionRegion,
} from "./answerSections";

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

function sectionsOf(plan: LongAnswerPlan): SectionRegion[] {
  if (!plan.collapsible) return [];
  return plan.regions.filter((region): region is SectionRegion => region.kind === "section");
}

function proseOf(parts: SectionRegion["parts"]): string {
  return parts
    .filter((part) => part.kind === "prose")
    .flatMap((part) => part.blocks.map((block) => block.text))
    .join("\n");
}

const introAnswer = `冒頭の結論です。

## 検討
検討の本文です。

## 根拠
根拠の本文です。
`;

const headingFirst = `## 結論
最初の結論本文です。

## 詳細
詳細本文は閉じる。
`;

describe("planLongAnswer", () => {
  it("stays expanded below 400 characters and collapses at the threshold", () => {
    const under = withLength(introAnswer, 399);
    const exact = withLength(introAnswer, 400);
    expect(under.length).toBe(399);
    expect(exact.length).toBe(400);
    expect(planLongAnswer(under).collapsible).toBe(false);
    const plan = planLongAnswer(exact);
    expect(plan.collapsible).toBe(true);
    const sections = sectionsOf(plan);
    expect(sections.map((section) => section.title)).toEqual(["検討", "根拠"]);
    expect(sections.every((section) => section.defaultOpen === false)).toBe(true);
    if (!plan.collapsible) return;
    const intro = plan.regions.find((region) => region.kind === "intro");
    expect(intro?.kind).toBe("intro");
    if (intro?.kind === "intro") expect(proseOf(intro.parts)).toContain("冒頭の結論です。");
  });

  it("keeps the first heading section open when the answer starts with a heading", () => {
    const plan = planLongAnswer(withLength(headingFirst, 400));
    const sections = sectionsOf(plan);
    expect(sections.map((section) => [section.title, section.defaultOpen])).toEqual([
      ["結論", true],
      ["詳細", false],
    ]);
    if (!plan.collapsible) throw new Error("expected sections");
    expect(plan.regions.some((region) => region.kind === "intro")).toBe(false);
  });

  it("treats a leading blank line as heading-first", () => {
    const plan = planLongAnswer(withLength(`\n\n${headingFirst}`, 400));
    expect(sectionsOf(plan).map((section) => section.defaultOpen)).toEqual([true, false]);
  });

  it("keeps the first section open when the lead-in is only headings, blanks, or rules", () => {
    const tails = "## 結論\n最初の結論本文です。\n\n## 理由\n理由本文は閉じる。\n";
    const leads = [
      "# 調査結果",
      "# 調査結果\n\n---",
      "# 調査結果\n\n***",
      "# 調査結果\n\n___",
      "# 調査結果\n\n### 注",
      "---",
      "***",
      "___",
      "- - -",
      "  * * *",
      "\n\n# 調査結果\n\n",
    ];
    for (const lead of leads) {
      const plan = planLongAnswer(withLength(`${lead}\n\n${tails}`, 400));
      expect(
        sectionsOf(plan).map((section) => [section.title, section.defaultOpen]),
        lead,
      ).toEqual([
        ["結論", true],
        ["理由", false],
      ]);
      if (!plan.collapsible) throw new Error(lead);
      expect(plan.regions[0]?.kind, lead).toBe("intro");
    }
  });

  it("closes every section when any prose precedes the split headings", () => {
    const tails = "## 結論\n最初の結論本文です。\n\n## 理由\n理由本文は閉じる。\n";
    const leads = [
      "# 調査結果\n\n補足の本文です。",
      "# 調査結果\n\n- 項目",
      "# 調査結果\n\n```\ncode\n```",
      "--- 注",
      "***注***",
    ];
    for (const lead of leads) {
      const plan = planLongAnswer(withLength(`${lead}\n\n${tails}`, 400));
      expect(
        sectionsOf(plan).map((section) => section.defaultOpen),
        lead,
      ).toEqual([false, false]);
      if (!plan.collapsible) throw new Error(lead);
      expect(plan.regions[0]?.kind, lead).toBe("intro");
    }
  });

  it("nests subheadings inside the primary section and keeps a lone title visible", () => {
    const nested = withLength(
      `# 回答
結論です。

## 検討
検討本文
### 細目
細目の本文

## 根拠
根拠本文
### もう一つの細目
`,
      400,
    );
    const plan = planLongAnswer(nested);
    const sections = sectionsOf(plan);
    expect(sections.map((section) => section.title)).toEqual(["検討", "根拠"]);
    expect(sections.map((section) => section.level)).toEqual([2, 2]);
    expect(proseOf(sections[0]!.parts)).toContain("### 細目");
    expect(proseOf(sections[0]!.parts)).toContain("細目の本文");
    expect(proseOf(sections[1]!.parts)).toContain("### もう一つの細目");
    expect(sections.every((section) => section.defaultOpen === false)).toBe(true);
    if (!plan.collapsible) throw new Error("expected sections");
    const intro = plan.regions[0];
    expect(intro?.kind).toBe("intro");
    if (intro?.kind === "intro") {
      expect(proseOf(intro.parts)).toContain("# 回答");
      expect(proseOf(intro.parts)).toContain("結論です。");
    }
  });

  it("does not split a repeated top level into its subheadings", () => {
    const plan = planLongAnswer(
      withLength(
        `# 甲
## 子
甲の子

# 乙
## 子乙
乙の子
`,
        400,
      ),
    );
    const sections = sectionsOf(plan);
    expect(sections.map((section) => section.title)).toEqual(["甲", "乙"]);
    expect(proseOf(sections[0]!.parts)).toContain("## 子");
    expect(proseOf(sections[0]!.parts)).toContain("甲の子");
    expect(sections.map((section) => section.title)).not.toContain("子");
  });

  it("ignores hash lines inside fences, mermaid, choices, and tilde fences", () => {
    const onlyFences = withLength(
      `前置きだけです。

\`\`\`
# 偽の見出し
# もう一つ
\`\`\`

\`\`\`mermaid
# 図の中
flowchart LR
  A --> B
\`\`\`

~~~
# チルダの中
~~~

\`\`\`choices
# 選択肢の中
甲
\`\`\`

<choices>
# タグの中
乙
</choices>
`,
      400,
    );
    expect(planLongAnswer(onlyFences).collapsible).toBe(false);

    const withReal = withLength(
      `${onlyFences.trim()}

## 本当の節
本文

## 次の節
続き
`,
      800,
    );
    const sections = sectionsOf(planLongAnswer(withReal));
    expect(sections.map((section) => section.title)).toEqual(["本当の節", "次の節"]);
    const plan = planLongAnswer(withReal);
    if (!plan.collapsible) throw new Error("expected sections");
    const intro = plan.regions.find((region) => region.kind === "intro");
    expect(intro?.kind).toBe("intro");
    if (intro?.kind === "intro") {
      expect(intro.parts.some((part) => part.kind === "choices")).toBe(true);
    }
  });

  it("does not collapse while streaming, even when the finished answer would", () => {
    const text = withLength(introAnswer, 500);
    expect(planLongAnswer(text).collapsible).toBe(true);
    expect(planLongAnswer(text, { streaming: true }).collapsible).toBe(false);
  });

  it("uses the unmarked length when han marks make the rendered text longer", () => {
    const marked = introAnswer.replace("検討", "\uE000検\uE001討");
    expect(marked.length).toBeGreaterThan(introAnswer.length);
    expect(planLongAnswer(marked, { length: 399 }).collapsible).toBe(false);
    const plan = planLongAnswer(marked, { length: 400 });
    expect(sectionsOf(plan).map((section) => section.title)).toEqual(["\uE000検\uE001討", "根拠"]);
  });
});

function renderAnswer(text: string, streaming = false) {
  const onCite = vi.fn();
  const onChoice = vi.fn();
  const view = render(
    <AssistantBody
      text={text}
      citeNos={new Set([1])}
      onCite={onCite}
      onChoice={onChoice}
      streaming={streaming}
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

describe("AssistantBody progressive disclosure", () => {
  it("keeps the opening conclusion and choices visible, and collapses the rest", () => {
    const { onChoice } = renderAnswer(richAnswer);
    expect(screen.getByText(/冒頭の結論です/)).toBeTruthy();
    expect(screen.queryByText(/検討の本文です/)).toBeNull();
    expect(screen.queryByRole("table")).toBeNull();
    expect(screen.queryByText(/const n = 1/)).toBeNull();
    expect(document.querySelector(".chat-mermaid")).toBeNull();
    expect(screen.queryByText(/選択の本文は隠す/)).toBeNull();
    expect((screen.getByRole("button", { name: "甲案" }) as HTMLButtonElement).disabled).toBe(
      false,
    );
    expect((screen.getByRole("button", { name: "乙案" }) as HTMLButtonElement).disabled).toBe(
      false,
    );
    fireEvent.click(screen.getByRole("button", { name: "甲案" }));
    expect(onChoice).toHaveBeenCalledWith("甲案");
    expect(screen.getByRole("button", { name: "すべて開く" })).toBeTruthy();
  });

  it("expands citations, tables, code, and mermaid, and toggles every section", () => {
    const { onCite } = renderAnswer(richAnswer);
    fireEvent.click(screen.getByRole("button", { name: "検討 開く" }));
    expect(screen.getByText(/検討の本文です/)).toBeTruthy();
    expect(screen.getByRole("table")).toBeTruthy();
    expect(screen.getByText(/const n = 1/)).toBeTruthy();
    expect(document.querySelector(".chat-mermaid")).not.toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "[1]" }));
    expect(onCite).toHaveBeenCalledWith(1);

    fireEvent.click(screen.getByRole("button", { name: "すべて開く" }));
    expect(screen.getByText(/選択の本文は隠す/)).toBeTruthy();
    expect(screen.getByRole("button", { name: "すべてたたむ" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "甲案" })).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "すべてたたむ" }));
    expect(screen.queryByText(/検討の本文です/)).toBeNull();
    expect(screen.queryByText(/選択の本文は隠す/)).toBeNull();
    expect(screen.queryByRole("table")).toBeNull();
    expect(screen.getByText(/冒頭の結論です/)).toBeTruthy();
    expect(screen.getByRole("button", { name: "甲案" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "すべて開く" })).toBeTruthy();
  });

  it("keeps a manual section toggle across an unrelated re-render", () => {
    const { rerender, onCite, onChoice } = renderAnswer(richAnswer);
    fireEvent.click(screen.getByRole("button", { name: "検討 開く" }));
    expect(screen.getByText(/検討の本文です/)).toBeTruthy();
    rerender(
      <AssistantBody
        text={richAnswer}
        citeNos={new Set([1])}
        onCite={onCite}
        onChoice={onChoice}
      />,
    );
    expect(screen.getByRole("button", { name: "検討 たたむ" })).toBeTruthy();
    expect(screen.getByText(/検討の本文です/)).toBeTruthy();
    expect(screen.queryByText(/選択の本文は隠す/)).toBeNull();
  });

  it("leaves every section expanded while streaming and collapses once the answer is complete", () => {
    vi.useFakeTimers();
    const { rerender, onCite, onChoice } = renderAnswer(richAnswer, true);
    expect(screen.queryByRole("button", { name: "すべて開く" })).toBeNull();
    expect(screen.getByText(/検討の本文です/)).toBeTruthy();
    expect(screen.getByText(/選択の本文は隠す/)).toBeTruthy();
    expect(screen.getByRole("button", { name: "甲案" })).toBeTruthy();
    rerender(
      <AssistantBody
        text={richAnswer}
        citeNos={new Set([1])}
        onCite={onCite}
        onChoice={onChoice}
        streaming={false}
      />,
    );
    expect(screen.getByRole("button", { name: "すべて開く" })).toBeTruthy();
    expect(screen.queryByText(/検討の本文です/)).toBeNull();
    expect(screen.getByText(/冒頭の結論です/)).toBeTruthy();
    expect(screen.getByRole("button", { name: "甲案" })).toBeTruthy();
  });

  it("keeps the first section open when the answer starts on a heading", () => {
    renderAnswer(withLength(headingFirst, 400));
    expect(screen.getByText(/最初の結論本文です/)).toBeTruthy();
    expect(screen.queryByText(/詳細本文は閉じる/)).toBeNull();
    expect(screen.getByRole("button", { name: "結論 たたむ" }).getAttribute("aria-expanded")).toBe(
      "true",
    );
    expect(screen.getByRole("button", { name: "詳細 開く" }).getAttribute("aria-expanded")).toBe(
      "false",
    );
  });

  it("keeps the conclusion open when the intro is only a title", () => {
    renderAnswer(
      withLength(
        `# 調査結果

## 結論
最初の結論本文です。

## 理由
理由本文は閉じる。
`,
        400,
      ),
    );
    expect(screen.getByRole("heading", { name: "調査結果" })).toBeTruthy();
    expect(screen.getByText(/最初の結論本文です/)).toBeTruthy();
    expect(screen.queryByText(/理由本文は閉じる/)).toBeNull();
    expect(screen.getByRole("button", { name: "結論 たたむ" }).getAttribute("aria-expanded")).toBe(
      "true",
    );
    expect(screen.getByRole("button", { name: "理由 開く" }).getAttribute("aria-expanded")).toBe(
      "false",
    );
    for (const name of ["結論 たたむ", "理由 開く", "すべて開く"]) {
      expect(screen.getByRole("button", { name }).hasAttribute(ANSWER_DISCLOSURE_ATTR)).toBe(true);
    }
  });
});

describe("heading copy buttons survive section toggles", () => {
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

  function expectHeadingCopies() {
    for (const title of headings) {
      expect(screen.getByRole("button", { name: `${title}をコピー` })).toBeTruthy();
    }
  }

  it("styles 開く and たたむ like the copy pill", () => {
    renderLongAnswer();
    const closed = screen.getByRole("button", { name: "根拠 開く" }).querySelector(".chat-section-state");
    expect(closed?.classList.contains("chat-tpl")).toBe(true);
    expect(closed?.textContent).toBe("開く");
    const opened = screen
      .getByRole("button", { name: "検討 たたむ" })
      .querySelector(".chat-section-state");
    expect(opened?.classList.contains("chat-tpl")).toBe(true);
    expect(opened?.textContent).toBe("たたむ");
    expect(screen.getByRole("button", { name: "検討をコピー" }).classList.contains("chat-tpl")).toBe(
      true,
    );
  });

  it("keeps every heading copy after opening and closing a section", () => {
    renderLongAnswer();
    expectHeadingCopies();
    fireEvent.click(screen.getByRole("button", { name: "根拠 開く" }));
    expectHeadingCopies();
    expect(screen.getByText(/根拠の本文です/)).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "根拠 たたむ" }));
    expectHeadingCopies();
    fireEvent.click(screen.getByRole("button", { name: "すべて開く" }));
    expectHeadingCopies();
    fireEvent.click(screen.getByRole("button", { name: "すべてたたむ" }));
    expectHeadingCopies();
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

  function renderLongAnswer() {
    const onCopy = vi.fn();
    render(
      <AssistantBody
        text={answer}
        citeNos={new Set()}
        onCite={() => {}}
        onChoice={() => {}}
        onCopy={onCopy}
      />,
    );
    return onCopy;
  }

  function expectTopLevelCopies() {
    for (const title of ["結論", "根拠", "補足"]) {
      expect(screen.getByRole("button", { name: `${title}をコピー` })).toBeTruthy();
    }
  }

  it("keeps top-level and visible nested copy buttons while sections open and close", () => {
    const onCopy = renderLongAnswer();
    expect(screen.getByText(/要点の本文です/)).toBeTruthy();
    expect(screen.queryByText(/詳細の本文です/)).toBeNull();
    expectTopLevelCopies();
    expect(screen.getByRole("button", { name: "要点をコピー" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "詳細をコピー" })).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "結論 たたむ" }));
    expectTopLevelCopies();
    expect(screen.queryByRole("button", { name: "要点をコピー" })).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "結論 開く" }));
    expectTopLevelCopies();
    expect(screen.getByRole("button", { name: "要点をコピー" })).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "根拠 開く" }));
    expectTopLevelCopies();
    expect(screen.getByRole("button", { name: "要点をコピー" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "詳細をコピー" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "根拠 たたむ" }));
    expectTopLevelCopies();
    expect(screen.getByRole("button", { name: "要点をコピー" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "詳細をコピー" })).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "すべて開く" }));
    expectTopLevelCopies();
    expect(screen.getByRole("button", { name: "要点をコピー" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "詳細をコピー" })).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "すべてたたむ" }));
    expectTopLevelCopies();
    expect(screen.queryByRole("button", { name: "要点をコピー" })).toBeNull();
    expect(screen.queryByRole("button", { name: "詳細をコピー" })).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "すべて開く" }));
    expectTopLevelCopies();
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

  function renderLongAnswer() {
    const onCopy = vi.fn();
    render(
      <AssistantBody
        text={answer}
        citeNos={new Set()}
        onCite={() => {}}
        onChoice={() => {}}
        onCopy={onCopy}
      />,
    );
    return onCopy;
  }

  function expectSectionCopies() {
    for (const title of ["結論", "根拠", "補足"]) {
      expect(screen.getByRole("button", { name: `${title}をコピー` })).toBeTruthy();
    }
  }

  it("keeps section copy buttons when the answer starts with one title", () => {
    const onCopy = renderLongAnswer();
    expect(screen.getByRole("heading", { name: "回答" })).toBeTruthy();
    expect(screen.getByText(/要点の本文です/)).toBeTruthy();
    expect(screen.queryByText(/根拠の本文です/)).toBeNull();
    expect(screen.getByRole("button", { name: "回答をコピー" })).toBeTruthy();
    expectSectionCopies();
    expect(screen.getByRole("button", { name: "要点をコピー" })).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "結論 たたむ" }));
    expectSectionCopies();
    expect(screen.getByRole("button", { name: "回答をコピー" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "要点をコピー" })).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "結論 開く" }));
    expectSectionCopies();
    expect(screen.getByRole("button", { name: "要点をコピー" })).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "根拠 開く" }));
    expectSectionCopies();
    expect(screen.getByRole("button", { name: "要点をコピー" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "根拠 たたむ" }));
    expectSectionCopies();
    expect(screen.getByRole("button", { name: "要点をコピー" })).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "すべて開く" }));
    expectSectionCopies();
    expect(screen.getByRole("button", { name: "回答をコピー" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "要点をコピー" })).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "すべてたたむ" }));
    expectSectionCopies();
    expect(screen.queryByRole("button", { name: "要点をコピー" })).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "すべて開く" }));
    expectSectionCopies();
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
    render(
      <AssistantBody
        text={"## 結論\n解除できます。\n\n```ts\nprint(1)\n```\n"}
        citeNos={new Set()}
        onCite={() => {}}
        onChoice={() => {}}
        onCopy={onCopy}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "結論をコピー" }));
    expect(onCopy).toHaveBeenCalledWith("## 結論\n解除できます。\n\n```ts\nprint(1)\n```");
    fireEvent.click(screen.getByRole("button", { name: "tsのコードをコピー" }));
    expect(onCopy).toHaveBeenCalledWith("print(1)");
  });
});
