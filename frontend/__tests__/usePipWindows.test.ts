import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { renderHook, act } from "@testing-library/react";
import { usePipWindows } from "@/hook/usePipWindows";
import { PIP_DEFAULT_WIDTH, PIP_VIEWPORT_MARGIN } from "@/lib/pipWindow";

const setViewport = (width: number, height: number) => {
  Object.defineProperty(window, "innerWidth", { value: width, writable: true, configurable: true });
  Object.defineProperty(window, "innerHeight", { value: height, writable: true, configurable: true });
};

describe("usePipWindows", () => {
  beforeEach(() => {
    setViewport(1280, 800);
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("tracks the window viewport and updates on resize", () => {
    const { result } = renderHook(() => usePipWindows());
    expect(result.current.viewport).toEqual({ width: 1280, height: 800 });

    act(() => {
      setViewport(900, 600);
      window.dispatchEvent(new Event("resize"));
    });
    expect(result.current.viewport).toEqual({ width: 900, height: 600 });
  });

  it("opens a window for a game and reports isOpen", () => {
    const { result } = renderHook(() => usePipWindows());

    expect(result.current.isOpen("game-1")).toBe(false);
    act(() => result.current.open("game-1"));

    expect(result.current.isOpen("game-1")).toBe(true);
    expect(result.current.windows).toHaveLength(1);
    expect(result.current.windows[0].gameId).toBe("game-1");
    expect(result.current.windows[0].rect.width).toBe(PIP_DEFAULT_WIDTH);
  });

  it("does not open duplicate windows for the same game, but raises it", () => {
    const { result } = renderHook(() => usePipWindows());

    act(() => result.current.open("game-1"));
    act(() => result.current.open("game-2"));
    const firstZ = result.current.windows[0].zIndex;
    const secondZ = result.current.windows[1].zIndex;
    expect(secondZ).toBeGreaterThan(firstZ);

    act(() => result.current.open("game-1"));
    expect(result.current.windows).toHaveLength(2);
    expect(result.current.windows[0].gameId).toBe("game-1");
    expect(result.current.windows[0].zIndex).toBeGreaterThan(result.current.windows[1].zIndex);
  });

  it("closes a window and leaves other windows untouched", () => {
    const { result } = renderHook(() => usePipWindows());

    act(() => {
      result.current.open("game-1");
      result.current.open("game-2");
    });
    act(() => result.current.close("game-1"));

    expect(result.current.isOpen("game-1")).toBe(false);
    expect(result.current.isOpen("game-2")).toBe(true);
    expect(result.current.windows).toHaveLength(1);

    act(() => result.current.close("missing"));
    expect(result.current.windows).toHaveLength(1);
  });

  it("focuses a window and updates its rect", () => {
    const { result } = renderHook(() => usePipWindows());

    act(() => {
      result.current.open("game-1");
      result.current.open("game-2");
    });
    act(() => result.current.focus("game-1"));
    expect(result.current.windows[0].zIndex).toBeGreaterThan(result.current.windows[1].zIndex);

    const rect = { x: 50, y: 60, width: 200, height: 200 };
    act(() => result.current.setRect("game-2", rect));
    expect(result.current.windows[1].rect).toEqual(rect);
  });

  it("closes all windows", () => {
    const { result } = renderHook(() => usePipWindows());

    act(() => {
      result.current.open("game-1");
      result.current.open("game-2");
    });
    act(() => result.current.closeAll());

    expect(result.current.windows).toEqual([]);
    expect(result.current.isOpen("game-1")).toBe(false);
  });

  it("clamps windows back into view when the viewport shrinks", () => {
    const { result } = renderHook(() => usePipWindows());

    act(() => result.current.open("game-1"));
    act(() => {
      setViewport(300, 300);
      window.dispatchEvent(new Event("resize"));
    });

    const { rect } = result.current.windows[0];
    expect(rect.x).toBeGreaterThanOrEqual(PIP_VIEWPORT_MARGIN);
    expect(rect.y).toBeGreaterThanOrEqual(PIP_VIEWPORT_MARGIN);
    expect(rect.x + rect.width).toBeLessThanOrEqual(300 - PIP_VIEWPORT_MARGIN);
    expect(rect.y + rect.height).toBeLessThanOrEqual(300 - PIP_VIEWPORT_MARGIN);
  });

  it("removes the resize listener on unmount", () => {
    const addSpy = vi.spyOn(window, "addEventListener");
    const removeSpy = vi.spyOn(window, "removeEventListener");

    const { unmount } = renderHook(() => usePipWindows());
    const resizeHandler = addSpy.mock.calls.find(([type]) => type === "resize")?.[1];
    expect(resizeHandler).toBeTypeOf("function");

    unmount();
    expect(removeSpy).toHaveBeenCalledWith("resize", resizeHandler);
  });

  it("does not update state after unmount when resize fires", () => {
    const { unmount } = renderHook(() => usePipWindows());
    unmount();
    expect(() => {
      window.dispatchEvent(new Event("resize"));
    }).not.toThrow();
  });
});
