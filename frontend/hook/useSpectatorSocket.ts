"use client";

import { useCallback, useEffect, useRef, useState } from "react";
import { Chess } from "chess.js";
import {
  createMockSpectatorGameState,
  getMockLiveGameById,
} from "@/constants/mockLiveGames";
import { endpoints, requestWebSocketTicket } from "@/lib/api";

export type SpectatorStatus =
  | "idle"
  | "connecting"
  | "connected"
  | "reconnecting"
  | "disconnected"
  | "error";

export interface SpectatorMove {
  from: string;
  to: string;
  san: string;
  color: "w" | "b";
  promotion?: string;
}

export interface SpectatorGameState {
  fen: string;
  moves: SpectatorMove[];
  whiteTime: number;
  blackTime: number;
  status: "playing" | "checkmate" | "stalemate" | "draw" | "resigned";
  spectatorCount: number;
  white: { address: string; elo: number };
  black: { address: string; elo: number };
  result?: "1-0" | "0-1" | "1/2-1/2";
}

export interface SpectatorChatMessage {
  id: number;
  user: string;
  message: string;
  receivedAt: number;
}

export interface SpectatorChatNotice {
  kind: "rejected" | "filtered";
  message: string;
}

interface UseSpectatorSocketReturn {
  status: SpectatorStatus;
  gameState: SpectatorGameState | null;
  chatMessages: SpectatorChatMessage[];
  chatNotice: SpectatorChatNotice | null;
  canSendChat: boolean;
  sendChatMessage: (message: string) => boolean;
  disconnect: () => void;
  reconnect: () => void;
}

const MAX_RECONNECT_ATTEMPTS = 10;
const INITIAL_RECONNECT_DELAY = 1000;
const MAX_RECONNECT_DELAY = 30000;
const RECONNECT_TIMEOUT = 3000;

function normalizeGameOverReason(reason: string): SpectatorGameState["status"] {
  const normalizedReason = reason.toLowerCase();

  if (normalizedReason.includes("mate")) {
    return "checkmate";
  }

  if (normalizedReason.includes("stale")) {
    return "stalemate";
  }

  if (normalizedReason.includes("draw")) {
    return "draw";
  }

  if (normalizedReason.includes("resign")) {
    return "resigned";
  }

  return "draw";
}

export function useSpectatorSocket(gameId: string | null): UseSpectatorSocketReturn {
  const [status, setStatus] = useState<SpectatorStatus>("idle");
  const [gameState, setGameState] = useState<SpectatorGameState | null>(null);
  const [chatMessages, setChatMessages] = useState<SpectatorChatMessage[]>([]);
  const [chatNotice, setChatNotice] = useState<SpectatorChatNotice | null>(null);
  const [canSendChat, setCanSendChat] = useState(false);

  const wsRef = useRef<WebSocket | null>(null);
  const createWebSocketRef = useRef<((attemptReconnect: boolean) => Promise<WebSocket | null>) | null>(null);
  const connectionRequestIdRef = useRef(0);
  const reconnectAttemptsRef = useRef(0);
  const reconnectTimeoutRef = useRef<NodeJS.Timeout | null>(null);
  const reconnectTimerRef = useRef<NodeJS.Timeout | null>(null);
  const isManualDisconnectRef = useRef(false);
  const isOnlineRef = useRef(typeof navigator !== "undefined" ? navigator.onLine : true);
  const chessRef = useRef(new Chess());
  const usingMockDataRef = useRef(false);
  const nextChatMessageIdRef = useRef(0);

  const clearReconnectTimeout = useCallback(() => {
    if (reconnectTimeoutRef.current) {
      clearTimeout(reconnectTimeoutRef.current);
      reconnectTimeoutRef.current = null;
    }

    if (reconnectTimerRef.current) {
      clearTimeout(reconnectTimerRef.current);
      reconnectTimerRef.current = null;
    }
  }, []);

  const calculateReconnectDelay = useCallback((attempt: number): number => {
    const baseDelay = INITIAL_RECONNECT_DELAY * Math.pow(2, attempt);
    const jitter = Math.random() * 0.3 * baseDelay;
    return Math.min(baseDelay + jitter, MAX_RECONNECT_DELAY);
  }, []);

  const bootstrapMockState = useCallback((nextGameId: string) => {
    usingMockDataRef.current = true;
    chessRef.current = new Chess();

    const mockState = createMockSpectatorGameState(nextGameId);
    try {
      chessRef.current.load(mockState.fen);
    } catch {
      chessRef.current.reset();
    }

    setGameState(mockState);
    setStatus("connected");
  }, []);

  const createWebSocket = useCallback(
    async (attemptReconnect = false): Promise<WebSocket | null> => {
      if (!gameId) {
        return null;
      }

      const requestId = ++connectionRequestIdRef.current;
      if (getMockLiveGameById(gameId)) {
        bootstrapMockState(gameId);
        return null;
      }

      try {
        setStatus(attemptReconnect ? "reconnecting" : "connecting");
        setCanSendChat(false);
        const ticket = await requestWebSocketTicket();
        if (requestId !== connectionRequestIdRef.current || isManualDisconnectRef.current) {
          return null;
        }
        const socketUrl = new URL(endpoints.games.spectate(gameId));
        socketUrl.searchParams.set("ticket", ticket);
        const ws = new WebSocket(socketUrl.toString());
        wsRef.current = ws;
        usingMockDataRef.current = false;

        ws.onopen = () => {
          if (wsRef.current !== ws) {
            return;
          }
          setStatus("connected");
          setCanSendChat(true);
          reconnectAttemptsRef.current = 0;
          ws.send(JSON.stringify({ type: "sync", gameId }));
        };

        ws.onmessage = (event) => {
          if (wsRef.current !== ws) {
            return;
          }

          try {
            const frame = JSON.parse(event.data) as Record<string, unknown>;
            const payload =
              frame.payload !== null && typeof frame.payload === "object"
                ? (frame.payload as Record<string, unknown>)
                : frame;
            const data = { ...payload, type: frame.type } as
              | (SpectatorGameState & { type: "sync" })
              | ({ type: "move"; fen?: string } & SpectatorMove)
              | { type: "clock"; whiteTime: number; blackTime: number }
              | { type: "spectator_count"; count: number }
              | { type: "game_over"; result: "1-0" | "0-1" | "1/2-1/2"; reason: string }
              | { type: "Chat"; user: string; message: string }
              | { type: "Error"; code: number; message: string };

            switch (data.type) {
              case "sync": {
                chessRef.current = new Chess();
                try {
                  chessRef.current.load(data.fen);
                } catch {
                  chessRef.current.reset();
                  for (const move of data.moves) {
                    try {
                      chessRef.current.move({
                        from: move.from,
                        to: move.to,
                        promotion: move.promotion ?? "q",
                      });
                    } catch {
                      break;
                    }
                  }
                }
                setGameState({
                  fen: data.fen,
                  moves: data.moves,
                  whiteTime: data.whiteTime,
                  blackTime: data.blackTime,
                  status: data.status,
                  spectatorCount: data.spectatorCount,
                  white: data.white,
                  black: data.black,
                  result: data.result,
                });
                break;
              }
              case "move": {
                setGameState((previousState) => {
                  if (!previousState) {
                    return previousState;
                  }

                  let nextFen = data.fen ?? previousState.fen;

                  try {
                    chessRef.current.move({
                      from: data.from,
                      to: data.to,
                      promotion: data.promotion ?? "q",
                    });
                    if (!data.fen) {
                      nextFen = chessRef.current.fen();
                    }
                  } catch {
                    nextFen = previousState.fen;
                  }

                  return {
                    ...previousState,
                    fen: nextFen,
                    moves: [
                      ...previousState.moves,
                      {
                        from: data.from,
                        to: data.to,
                        san: data.san,
                        color: data.color,
                        promotion: data.promotion,
                      },
                    ],
                  };
                });
                break;
              }
              case "clock": {
                setGameState((previousState) =>
                  previousState
                    ? {
                        ...previousState,
                        whiteTime: data.whiteTime,
                        blackTime: data.blackTime,
                      }
                    : previousState,
                );
                break;
              }
              case "spectator_count": {
                setGameState((previousState) =>
                  previousState
                    ? {
                        ...previousState,
                        spectatorCount: data.count,
                      }
                    : previousState,
                );
                break;
              }
              case "game_over": {
                setGameState((previousState) =>
                  previousState
                    ? {
                        ...previousState,
                        status: normalizeGameOverReason(data.reason),
                        result: data.result,
                      }
                    : previousState,
                );
                break;
              }
              case "Chat": {
                if (typeof data.user !== "string" || typeof data.message !== "string") {
                  break;
                }

                setChatMessages((previousMessages) => [
                  ...previousMessages,
                  {
                    id: nextChatMessageIdRef.current++,
                    user: data.user,
                    message: data.message,
                    receivedAt: Date.now(),
                  },
                ]);
                break;
              }
              case "Error": {
                if (typeof data.message !== "string") {
                  break;
                }

                setChatNotice({
                  kind: data.code === 4222 ? "filtered" : "rejected",
                  message: data.message,
                });
                break;
              }
            }
          } catch {
            setStatus("error");
            setCanSendChat(false);
          }
        };

        ws.onerror = () => {
          if (wsRef.current === ws) {
            setStatus("error");
            setCanSendChat(false);
          }
        };

        ws.onclose = () => {
          const isCurrentSocket = wsRef.current === ws;
          if (isCurrentSocket) {
            wsRef.current = null;
            setCanSendChat(false);
          }

          if (isManualDisconnectRef.current) {
            isManualDisconnectRef.current = false;
            setStatus("idle");
            return;
          }

          if (!isCurrentSocket) {
            return;
          }

          setStatus("disconnected");

          if (!isOnlineRef.current || usingMockDataRef.current) {
            return;
          }

          if (reconnectAttemptsRef.current >= MAX_RECONNECT_ATTEMPTS) {
            setStatus("error");
            return;
          }

          const delay = calculateReconnectDelay(reconnectAttemptsRef.current);
          reconnectTimeoutRef.current = setTimeout(() => {
            reconnectAttemptsRef.current += 1;
            createWebSocket(true);
          }, delay);

          reconnectTimerRef.current = setTimeout(() => {
            setStatus("reconnecting");
          }, RECONNECT_TIMEOUT);
        };

        return ws;
      } catch (error) {
        if (requestId !== connectionRequestIdRef.current || isManualDisconnectRef.current) {
          return null;
        }
        console.error("[SpectatorWebSocket] Failed to obtain ticket or create socket:", error);
        setStatus("error");
        setCanSendChat(false);
        if (!isManualDisconnectRef.current && reconnectAttemptsRef.current < MAX_RECONNECT_ATTEMPTS) {
          const delay = calculateReconnectDelay(reconnectAttemptsRef.current);
          reconnectTimeoutRef.current = setTimeout(() => {
            reconnectAttemptsRef.current += 1;
            void createWebSocketRef.current?.(true);
          }, delay);
        }
        return null;
      }
    },
    [bootstrapMockState, calculateReconnectDelay, gameId],
  );
  createWebSocketRef.current = createWebSocket;

  const sendChatMessage = useCallback((message: string): boolean => {
    const trimmedMessage = message.trim();
    const socket = wsRef.current;
    if (!trimmedMessage || !socket || socket.readyState !== WebSocket.OPEN) {
      return false;
    }

    try {
      socket.send(JSON.stringify({
        type: "Chat",
        // WsMessage::Chat requires the field, but the backend uses its authenticated username.
        payload: { user: "", message: trimmedMessage },
      }));
      setChatNotice(null);
      return true;
    } catch (error) {
      console.error("[SpectatorWebSocket] Failed to send chat message:", error);
      setChatNotice({
        kind: "rejected",
        message: "Your message could not be sent. Please try again.",
      });
      return false;
    }
  }, []);

  const disconnect = useCallback(() => {
    isManualDisconnectRef.current = true;
    connectionRequestIdRef.current++;
    clearReconnectTimeout();
    reconnectAttemptsRef.current = 0;
    usingMockDataRef.current = false;
    setCanSendChat(false);

    if (wsRef.current) {
      wsRef.current.close(1000, "Manual disconnect");
      wsRef.current = null;
    } else {
      setStatus(gameId ? "idle" : "idle");
    }
  }, [clearReconnectTimeout, gameId]);

  const reconnect = useCallback(() => {
    if (!gameId) {
      setStatus("idle");
      return;
    }

    clearReconnectTimeout();
    reconnectAttemptsRef.current = 0;
    isManualDisconnectRef.current = true;
    usingMockDataRef.current = false;
    setCanSendChat(false);

    if (wsRef.current) {
      wsRef.current.close();
      wsRef.current = null;
    }

    isManualDisconnectRef.current = false;
    setGameState(null);
    createWebSocket(true);
  }, [clearReconnectTimeout, createWebSocket, gameId]);

  useEffect(() => {
    const handleOnline = () => {
      isOnlineRef.current = true;
      if (status === "disconnected" && gameId && !usingMockDataRef.current) {
        reconnectAttemptsRef.current = 0;
        createWebSocket(true);
      }
    };

    const handleOffline = () => {
      isOnlineRef.current = false;
      setCanSendChat(false);
      clearReconnectTimeout();
    };

    window.addEventListener("online", handleOnline);
    window.addEventListener("offline", handleOffline);

    return () => {
      window.removeEventListener("online", handleOnline);
      window.removeEventListener("offline", handleOffline);
    };
  }, [clearReconnectTimeout, createWebSocket, gameId, status]);

  useEffect(() => {
    setChatMessages([]);
    setChatNotice(null);
    setCanSendChat(false);

    if (!gameId) {
      clearReconnectTimeout();
      setStatus("idle");
      setGameState(null);
      return;
    }

    isManualDisconnectRef.current = false;
    let active = true;
    void createWebSocket(false).then((ws) => {
      if (!active) ws?.close();
    });

    return () => {
      active = false;
      isManualDisconnectRef.current = true;
      clearReconnectTimeout();
      usingMockDataRef.current = false;
      if (wsRef.current) {
        wsRef.current.close();
        wsRef.current = null;
      }
    };
  }, [clearReconnectTimeout, createWebSocket, gameId]);

  useEffect(() => {
    return () => {
      clearReconnectTimeout();
      if (wsRef.current) {
        wsRef.current.close();
      }
    };
  }, [clearReconnectTimeout]);

  return {
    status,
    gameState,
    chatMessages,
    chatNotice,
    canSendChat,
    sendChatMessage,
    disconnect,
    reconnect,
  };
}
