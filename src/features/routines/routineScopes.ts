export type RoutineScopeOption = {
  path: string;
  label: string;
};

export type SearchScopeRow = {
  path: string;
  label: string;
  isRoot?: boolean;
};

export type SearchScopesResult = {
  recent?: SearchScopeRow[];
  scopes?: SearchScopeRow[];
};

function samePath(a: string, b: string): boolean {
  return a.replace(/\//g, "\\").toLowerCase() === b.replace(/\//g, "\\").toLowerCase();
}

function formatMailScopeLabel(raw: string): string {
  const parts = raw
    .split(/[\\/]/)
    .map((part) => part.trim())
    .filter(Boolean);
  if (parts.length <= 1) return raw.trim();
  return `${parts.slice(1).join("／")}（${parts[0]}）`;
}

function scopeLabel(path: string, label?: string | null): string {
  if (label && label.trim()) return label.trim();
  if (path.startsWith("mailfolder:")) {
    return formatMailScopeLabel(path.slice("mailfolder:".length));
  }
  return path;
}

/** File roots, subfolders, and selected mail folders, keeping a saved path that is no longer listed. */
export function buildRoutineScopeOptions(input: {
  scopes?: SearchScopeRow[];
  recent?: SearchScopeRow[];
  mailNames?: string[];
  folders?: Array<{ path: string }>;
  savedPath?: string;
}): RoutineScopeOption[] {
  const out: RoutineScopeOption[] = [];
  const add = (path: string, label?: string | null) => {
    const trimmed = path.trim();
    if (!trimmed) return;
    if (out.some((row) => samePath(row.path, trimmed))) return;
    out.push({ path: trimmed, label: scopeLabel(trimmed, label) });
  };

  for (const row of input.recent ?? []) add(row.path, row.label);
  for (const row of input.scopes ?? []) add(row.path, row.label);
  for (const name of input.mailNames ?? []) {
    const trimmed = name.trim();
    if (!trimmed) continue;
    add(`mailfolder:${trimmed}`, formatMailScopeLabel(trimmed));
  }
  if (out.length === 0) {
    for (const folder of input.folders ?? []) add(folder.path, folder.path);
  }

  const saved = input.savedPath?.trim() ?? "";
  if (saved && !out.some((row) => samePath(row.path, saved))) {
    add(saved, saved);
  }
  return out;
}
