import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { renderHook } from "@testing-library/react";
import { useGameShortcuts, type GameShortcutActions } from "@/hook/useGameShortcuts";

const mockPreferences = vi.hoisted(() => ({ keyboardShortcutsEnabled: true }));

vi.mock("@/context/GamePreferencesContext", () => ({
  useGamePreferences: () => ({ preferences: mockPreferences }),
}));

const makeActions = (): Required<GameShortcutActions> => ({
  flipBoard: vi.fn(),
  stepBack: vi.fn(),
  stepForward: vi.fn(),
  openChat: vi.fn(),
  resign: vi.fn(),
  help: vi.fn(),
});

const pressKey = (
  key: string,
  options: KeyboardEventInit & { target?: EventTarget } = {},
) => {
  const { target, ...init } = options;
  const event = new KeyboardEvent("keydown", {
    key,
    bubbles: true,
    cancelable: true,
    ...init,
  });
  (target ?? window).dispatchEvent(event);
  return event;
};

describe("useGameShortcuts", () => {
  beforeEach(() => {
    mockPreferences.keyboardShortcutsEnabled = true;
    document.body.innerHTML = "";
  });

  afterEach(() => {
    vi.restoreAllMocks();
    document.body.innerHTML = "";
  });

  it.each([
    ["f", "flipBoard"],
    ["ArrowLeft", "stepBack"],
    ["ArrowRight", "stepForward"],
    ["c", "openChat"],
    ["r", "resign"],
    ["?", "help"],
  ] as const)("maps '%s' to %s and prevents default", (key, action) => {
    const actions = makeActions();
    renderHook(() => useGameShortcuts(actions));

    const event = pressKey(key);

    expect(actions[action]).toHaveBeenCalledTimes(1);
    expect(event.defaultPrevented).toBe(true);
  });

  it("ignores keys typed into inputs, textareas, selects and contentEditable", () => {
    const actions = makeActions();
    renderHook(() => useGameShortcuts(actions));

    const input = document.createElement("input");
    const textarea = document.createElement("textarea");
    const select = document.createElement("select");
    const editable = document.createElement("div");
    editable.setAttribute("contenteditable", "true");
    Object.defineProperty(editable, "isContentEditable", { value: true });
    document.body.append(input, textarea, select, editable);

    for (const target of [input, textarea, select, editable]) {
      const event = pressKey("f", { target });
      expect(event.defaultPrevented).toBe(false);
    }
    expect(actions.flipBoard).not.toHaveBeenCalled();
  });

  it.each([
    ["ctrlKey", { ctrlKey: true }],
    ["metaKey", { metaKey: true }],
    ["altKey", { altKey: true }],
  ] as const)("ignores shortcuts with %s held", (_name, modifiers) => {
    const actions = makeActions();
    renderHook(() => useGameShortcuts(actions));

    const event = pressKey("f", modifiers);

    expect(actions.flipBoard).not.toHaveBeenCalled();
    expect(event.defaultPrevented).toBe(false);
  });

  it("ignores key repeat events", () => {
    const actions = makeActions();
    renderHook(() => useGameShortcuts(actions));

    const event = pressKey("f", { repeat: true });

    expect(actions.flipBoard).not.toHaveBeenCalled();
    expect(event.defaultPrevented).toBe(false);
  });

  it("ignores events already default-prevented", () => {
    const actions = makeActions();
    renderHook(() => useGameShortcuts(actions));

    const event = new KeyboardEvent("keydown", { key: "f", cancelable: true });
    event.preventDefault();
    window.dispatchEvent(event);

    expect(actions.flipBoard).not.toHaveBeenCalled();
  });

  it("ignores unbound keys without preventing default", () => {
    const actions = makeActions();
    renderHook(() => useGameShortcuts(actions));

    const event = pressKey("x");

    expect(actions.flipBoard).not.toHaveBeenCalled();
    expect(actions.openChat).not.toHaveBeenCalled();
    expect(event.defaultPrevented).toBe(false);
  });

  it("does nothing when disabled via argument", () => {
    const actions = makeActions();
    renderHook(() => useGameShortcuts(actions, false));

    const event = pressKey("f");

    expect(actions.flipBoard).not.toHaveBeenCalled();
    expect(event.defaultPrevented).toBe(false);
  });

  it("does nothing when keyboard shortcuts are disabled in preferences", () => {
    mockPreferences.keyboardShortcutsEnabled = false;
    const actions = makeActions();
    renderHook(() => useGameShortcuts(actions));

    pressKey("f");

    expect(actions.flipBoard).not.toHaveBeenCalled();
  });

  it("blocks shortcuts while a modal dialog is open, except help", () => {
    const actions = makeActions();
    renderHook(() => useGameShortcuts(actions));

    const dialog = document.createElement("div");
    dialog.setAttribute("role", "dialog");
    dialog.setAttribute("aria-modal", "true");
    document.body.append(dialog);

    const flipEvent = pressKey("f");
    expect(actions.flipBoard).not.toHaveBeenCalled();
    expect(flipEvent.defaultPrevented).toBe(false);

    const helpEvent = pressKey("?");
    expect(actions.help).toHaveBeenCalledTimes(1);
    expect(helpEvent.defaultPrevented).toBe(true);
  });

  it("removes the keydown listener on unmount", () => {
    const addSpy = vi.spyOn(window, "addEventListener");
    const removeSpy = vi.spyOn(window, "removeEventListener");
    const actions = makeActions();

    const { unmount } = renderHook(() => useGameShortcuts(actions));
    const keydownHandler = addSpy.mock.calls.find(([type]) => type === "keydown")?.[1];
    expect(keydownHandler).toBeTypeOf("function");

    unmount();
    expect(removeSpy).toHaveBeenCalledWith("keydown", keydownHandler);

    pressKey("f");
    expect(actions.flipBoard).not.toHaveBeenCalled();
  });
});
