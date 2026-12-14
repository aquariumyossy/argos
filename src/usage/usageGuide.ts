import guide from "./guide.json";

export type UsageSection = {
  id: string;
  title: string;
  body: string;
};

export const usageSections: UsageSection[] = guide.sections;

/** Plain text the settings screen and the LLM tool both render from `guide.json`. */
export function renderUsageText(sections: UsageSection[] = usageSections): string {
  return sections.map((section) => `${section.title}\n${section.body}`).join("\n\n");
}
