import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import Chat from "./Chat";

const { mockInvoke } = vi.hoisted(() => ({
  mockInvoke: vi.fn(),
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: async () => () => {},
}));

vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({
    onFocusChanged: async () => () => {},
    onCloseRequested: async () => () => {},
  }),
}));

vi.mock("@tauri-apps/api/webview", () => ({
  getCurrentWebview: () => ({
    onDragDropEvent: async () => () => {},
  }),
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: vi.fn(),
}));

vi.mock("@tauri-apps/plugin-clipboard-manager", () => ({
  writeText: vi.fn(),
}));

vi.mock("mermaid", () => ({
  default: {
    initialize: () => {},
    render: async () => ({ svg: "<svg></svg>" }),
  },
}));

function thread(id: string) {
  return {
    id,
    title: id,
    pathPrefix: "",
    noteId: "",
    sortOrder: 0,
    createdAt: 1,
    updatedAt: 1,
  };
}

const NO_THREAD = "";

/** Each thread answers with its own model. `held` keeps one answer back. */
function mockThreads(ids: string[], held?: string) {
  let threads = ids.map(thread);
  let activeId: string | null = ids[0] ?? null;
  let release: (name: string) => void = () => {};
  mockInvoke.mockImplementation(async (cmd: string, args?: { id?: string; threadId?: string }) => {
    switch (cmd) {
      case "is_app_ready":
        return true;
      case "get_settings":
        return { fontSize: 14, searxngUrl: "", searchMode: "local" };
      case "llm_thinking_budget":
        return { state: "unset" };
      case "llm_active_model": {
        const id = args?.threadId ?? NO_THREAD;
        if (id === held) {
          return new Promise<string>((resolve) => {
            release = resolve;
          });
        }
        return `model-${id || "default"}`;
      }
      case "llm_list_threads":
        return threads;
      case "llm_get_active_thread":
        return threads.find((t) => t.id === activeId) ?? null;
      case "llm_set_active_thread":
        activeId = args?.id ?? null;
        return threads.find((t) => t.id === activeId) ?? null;
      case "llm_create_thread": {
        const made = thread("new");
        threads = [made, ...threads];
        activeId = made.id;
        return made;
      }
      case "llm_delete_thread":
        threads = threads.filter((t) => t.id !== args?.id);
        if (activeId === args?.id) activeId = null;
        return null;
      case "llm_list_messages":
      case "llm_list_sources":
      case "list_notes":
      case "list_folders":
        return [];
      default:
        return null;
    }
  });
  return {
    answerHeld: (name: string) => act(async () => release(name)),
  };
}

function shownModel(name: string) {
  return screen.findByRole("button", { name: `モデルの切り替え（使用中: ${name}）` });
}

function askedFor(threadId: string) {
  return waitFor(() =>
    expect(mockInvoke).toHaveBeenCalledWith(
      "llm_active_model",
      threadId ? { threadId } : {},
    ),
  );
}

function confirmDeletion() {
  const dialog = screen.getByRole("alertdialog");
  fireEvent.click(within(dialog).getByRole("button", { name: "削除" }));
}

describe("active model in the composer", () => {
  beforeEach(() => {
    mockInvoke.mockReset();
  });

  afterEach(() => {
    cleanup();
  });

  it("follows a newly created thread", async () => {
    mockThreads(["a"]);
    render(<Chat />);
    await shownModel("model-a");

    fireEvent.click(screen.getByRole("button", { name: "新規" }));

    await shownModel("model-new");
  });

  it("follows deletion down to an empty thread list", async () => {
    mockThreads(["a", "b"]);
    render(<Chat />);
    await shownModel("model-a");

    fireEvent.click(screen.getAllByRole("button", { name: "会話を削除" })[0]);
    confirmDeletion();
    await shownModel("model-b");

    fireEvent.click(screen.getByRole("button", { name: "会話を削除" }));
    confirmDeletion();
    await shownModel("model-default");
  });

  it("drops a late answer for the deleted last thread", async () => {
    const chat = mockThreads(["a"], "a");
    render(<Chat />);
    await askedFor("a");

    fireEvent.click(await screen.findByRole("button", { name: "会話を削除" }));
    confirmDeletion();
    await shownModel("model-default");
    await chat.answerHeld("model-a");

    await shownModel("model-default");
  });

  it("drops a late answer for the empty state after a thread is created", async () => {
    const chat = mockThreads([], NO_THREAD);
    render(<Chat />);
    await askedFor(NO_THREAD);

    fireEvent.click(screen.getByRole("button", { name: "新規" }));
    await shownModel("model-new");
    await chat.answerHeld("model-default");

    await shownModel("model-new");
  });
});
