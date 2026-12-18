import { act, renderHook, waitFor } from "@testing-library/react";
import { useSpectatorSocket } from "@/hook/useSpectatorSocket";
import { setSessionAccessToken } from "@/lib/sessionToken";

class MockWebSocket {
  static instances: MockWebSocket[] = [];
  static OPEN = 1;
  static CONNECTING = 0;
  static CLOSED = 3;

  url: string;
  readyState = MockWebSocket.CONNECTING;
  onopen: (() => void) | null = null;
  onmessage: ((event: { data: string }) => void) | null = null;
  onerror: (() => void) | null = null;
  onclose: ((event: { code: number; reason: string }) => void) | null = null;

  constructor(url: string) {
    this.url = url;
    MockWebSocket.instances.push(this);
  }

  send = vi.fn();

  close(code = 1000, reason = "") {
    this.readyState = MockWebSocket.CLOSED;
    this.onclose?.({ code, reason });
  }

  emitOpen() {
    this.readyState = MockWebSocket.OPEN;
    this.onopen?.();
  }

  emitMessage(data: unknown) {
    this.onmessage?.({ data: JSON.stringify(data) });
  }
}

describe("useSpectatorSocket", () => {
  const originalWebSocket = globalThis.WebSocket;

  beforeEach(() => {
    MockWebSocket.instances = [];
    vi.stubGlobal("WebSocket", MockWebSocket as unknown as typeof WebSocket);
    setSessionAccessToken("test-access-token");
    vi.stubGlobal(
      "fetch",
      vi.fn().mockResolvedValue({
        ok: true,
        json: async () => ({ ticket: "spectator-ticket", expires_in: 60 }),
      }),
    );
  });

  afterEach(() => {
    vi.unstubAllGlobals();
    globalThis.WebSocket = originalWebSocket;
    setSessionAccessToken(null);
  });

  it("initializes with idle status and null game state when no game is selected", () => {
    const { result } = renderHook(() => useSpectatorSocket(null));

    expect(result.current.status).toBe("idle");
    expect(result.current.gameState).toBeNull();
  });

  it("exposes disconnect and reconnect callbacks", () => {
    const { result } = renderHook(() => useSpectatorSocket(null));

    expect(typeof result.current.disconnect).toBe("function");
    expect(typeof result.current.reconnect).toBe("function");
  });

  it("stores sync state for live websocket games", async () => {
    const { result } = renderHook(() => useSpectatorSocket("live-game-42"));

    await waitFor(() => {
      expect(MockWebSocket.instances.length).toBeGreaterThan(0);
    });

    act(() => {
      for (const socket of MockWebSocket.instances) {
        socket.emitOpen();
        socket.emitMessage({
          type: "sync",
          fen: "rnbqkbnr/pppppppp/8/8/4P3/8/PPPP1PPP/RNBQKBNR b KQkq - 0 1",
          moves: [{ from: "e2", to: "e4", san: "e4", color: "w" }],
          whiteTime: 600,
          blackTime: 600,
          status: "playing",
          spectatorCount: 9,
          white: { address: "GWHITE123456", elo: 1300 },
          black: { address: "GBLACK654321", elo: 1290 },
        });
      }
    });

    await waitFor(() => {
      expect(MockWebSocket.instances.at(-1)?.url).toContain(
        "/v1/ws/game/live-game-42?role=spectator&ticket=spectator-ticket",
      );
      expect(result.current.gameState?.fen).toContain("4P3");
      expect(result.current.gameState?.spectatorCount).toBe(9);
    });
  });

  it("sends chat with the backend's tagged payload protocol", async () => {
    const { result } = renderHook(() => useSpectatorSocket("live-game-42"));
    await waitFor(() => expect(MockWebSocket.instances).toHaveLength(1));
    const socket = MockWebSocket.instances[0];
    act(() => socket.emitOpen());
    await waitFor(() => expect(result.current.canSendChat).toBe(true));

    let sent = false;
    act(() => {
      sent = result.current.sendChatMessage("  Hello spectators  ");
    });

    expect(sent).toBe(true);
    expect(socket.send).toHaveBeenLastCalledWith(
      JSON.stringify({
        type: "Chat",
        payload: { user: "", message: "Hello spectators" },
      }),
    );
  });

  it("adds multiple accepted chat messages from backend frames", async () => {
    const { result } = renderHook(() => useSpectatorSocket("live-game-42"));
    await waitFor(() => expect(MockWebSocket.instances).toHaveLength(1));
    const socket = MockWebSocket.instances[0];
    act(() => {
      socket.emitOpen();
      socket.emitMessage({
        type: "Chat",
        payload: { user: "Alice", message: "Good game" },
      });
      socket.emitMessage({
        type: "Chat",
        payload: { user: "Bob", message: "Nice move" },
      });
    });

    expect(result.current.chatMessages.map(({ user, message }) => [user, message])).toEqual([
      ["Alice", "Good game"],
      ["Bob", "Nice move"],
    ]);
    expect(result.current.chatMessages.every(({ receivedAt }) => receivedAt > 0)).toBe(true);
  });

  it("shows moderation rejection feedback without adding a chat message", async () => {
    const { result } = renderHook(() => useSpectatorSocket("live-game-42"));
    await waitFor(() => expect(MockWebSocket.instances).toHaveLength(1));
    const socket = MockWebSocket.instances[0];
    act(() => {
      socket.emitOpen();
      socket.emitMessage({
        type: "Error",
        payload: { code: 4220, message: "Your message was blocked." },
      });
    });

    expect(result.current.chatNotice).toEqual({
      kind: "rejected",
      message: "Your message was blocked.",
    });
    expect(result.current.chatMessages).toEqual([]);
  });

  it("distinguishes a filtered-but-published moderation warning from rejection", async () => {
    const { result } = renderHook(() => useSpectatorSocket("live-game-42"));
    await waitFor(() => expect(MockWebSocket.instances).toHaveLength(1));
    const socket = MockWebSocket.instances[0];
    act(() => {
      socket.emitOpen();
      socket.emitMessage({
        type: "Error",
        payload: { code: 4222, message: "Your message was filtered." },
      });
    });

    expect(result.current.chatNotice).toEqual({
      kind: "filtered",
      message: "Your message was filtered.",
    });
    expect(result.current.chatMessages).toEqual([]);
  });

  it("does not submit an empty chat message", async () => {
    const { result } = renderHook(() => useSpectatorSocket("live-game-42"));
    await waitFor(() => expect(MockWebSocket.instances).toHaveLength(1));
    const socket = MockWebSocket.instances[0];
    act(() => socket.emitOpen());

    let sent = true;
    act(() => {
      sent = result.current.sendChatMessage("   ");
    });

    expect(sent).toBe(false);
    expect(socket.send).toHaveBeenCalledTimes(1);
  });

  it("disables chat after a socket disconnects", async () => {
    const { result, unmount } = renderHook(() => useSpectatorSocket("live-game-42"));
    await waitFor(() => expect(MockWebSocket.instances).toHaveLength(1));
    const socket = MockWebSocket.instances[0];
    act(() => socket.emitOpen());
    await waitFor(() => expect(result.current.canSendChat).toBe(true));

    act(() => socket.close(1006, "Network unavailable"));

    expect(result.current.status).toBe("disconnected");
    expect(result.current.canSendChat).toBe(false);
    unmount();
  });

  it("ignores frames from an old socket after reconnecting", async () => {
    const { result } = renderHook(() => useSpectatorSocket("live-game-42"));
    await waitFor(() => expect(MockWebSocket.instances).toHaveLength(1));
    const previousSocket = MockWebSocket.instances[0];
    act(() => previousSocket.emitOpen());

    act(() => result.current.reconnect());
    await waitFor(() => expect(MockWebSocket.instances).toHaveLength(2));
    const activeSocket = MockWebSocket.instances[1];
    act(() => {
      activeSocket.emitOpen();
      previousSocket.emitMessage({
        type: "Chat",
        payload: { user: "Old", message: "Stale frame" },
      });
      activeSocket.emitMessage({
        type: "Chat",
        payload: { user: "Current", message: "Fresh frame" },
      });
    });

    expect(result.current.chatMessages.map(({ message }) => message)).toEqual(["Fresh frame"]);
    expect(previousSocket.onmessage).not.toBeNull();
    expect(activeSocket.onmessage).not.toBeNull();
  });
});
