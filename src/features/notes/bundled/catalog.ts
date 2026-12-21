import sozokuKankei from "./sozoku-kankei.md?raw";
import jikeiretsu from "./jikeiretsu.md?raw";
import kankeiZu from "./kankei-zu.md?raw";
import zaisanMokuroku from "./zaisan-mokuroku.md?raw";
import songaiKeisan from "./songai-keisan.md?raw";
import jukyoshoChosa from "./jukyosho-chosa.md?raw";
import soshoBunseki from "./sosho-bunseki.md?raw";
import keiyakuReview from "./keiyaku-review.md?raw";
import ninpiHanron from "./ninpi-hanron.md?raw";
import shokoSetsumei from "./shoko-setsumei.md?raw";
import shokaiSodan from "./shokai-sodan.md?raw";

export type BundledTemplateKind = "html" | "procedure";

export type BundledNoteTemplate = {
  id: string;
  title: string;
  description: string;
  kind: BundledTemplateKind;
  memo: string;
};

export const BUNDLED_NOTE_TEMPLATES: BundledNoteTemplate[] = [
  {
    id: "sozoku-kankei",
    title: "【手順】相続関係図の作り方",
    description: "戸籍などから相続関係図をA4横で作るHTMLひな形です。",
    kind: "html",
    memo: sozokuKankei,
  },
  {
    id: "jikeiretsu",
    title: "【手順】時系列表の作り方",
    description: "事件の年月日・事実・証拠を並べるA4時系列表のHTMLひな形です。",
    kind: "html",
    memo: jikeiretsu,
  },
  {
    id: "kankei-zu",
    title: "【手順】当事者・関係者相関図の作り方",
    description: "当事者と関係者の箱と線を自動配置する相関図のHTMLひな形です。",
    kind: "html",
    memo: kankeiZu,
  },
  {
    id: "zaisan-mokuroku",
    title: "【手順】財産目録・資産負債一覧の作り方",
    description: "家庭裁判所の財産目録・遺産目録に沿った一覧表のHTMLひな形です。",
    kind: "html",
    memo: zaisanMokuroku,
  },
  {
    id: "songai-keisan",
    title: "【手順】損害賠償・請求金額計算書の作り方",
    description: "積極・消極損害、慰謝料、過失相殺を計算するHTMLひな形です。",
    kind: "html",
    memo: songaiKeisan,
  },
  {
    id: "jukyosho-chosa",
    title: "【手順】住居所調査報告書の作り方",
    description: "付郵便送達・公示送達用の住居所調査報告書のHTMLひな形です。",
    kind: "html",
    memo: jukyoshoChosa,
  },
  {
    id: "sosho-bunseki",
    title: "【手順】訴訟事件分析ノートの作り方",
    description: "事件概要から今後の方針まで6節で整理する手順ノートです。",
    kind: "procedure",
    memo: soshoBunseki,
  },
  {
    id: "keiyaku-review",
    title: "【手順】契約書レビュー整理ノート",
    description: "契約の条件とリスク条項、確認事項を整理する手順ノートです。",
    kind: "procedure",
    memo: keiyakuReview,
  },
  {
    id: "ninpi-hanron",
    title: "【手順】相手方書面の認否・反論整理ノート",
    description: "相手方の主張を段落ごとに認否し、反論方針をまとめる手順ノートです。",
    kind: "procedure",
    memo: ninpiHanron,
  },
  {
    id: "shoko-setsumei",
    title: "【手順】証拠説明書（案）の作り方",
    description: "書証と電子証拠を兼ねた証拠説明書（案）を作る手順ノートです。",
    kind: "procedure",
    memo: shokoSetsumei,
  },
  {
    id: "shokai-sodan",
    title: "【手順】初回法律相談・受任前整理ノート",
    description: "初回相談の事実、希望、不足資料、受任判断を整理する手順ノートです。",
    kind: "procedure",
    memo: shokaiSodan,
  },
];