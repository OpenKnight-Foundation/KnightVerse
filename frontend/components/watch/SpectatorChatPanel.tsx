"use client";

import { useState, type FormEvent } from "react";
import type {
  SpectatorChatMessage,
  SpectatorChatNotice,
  SpectatorStatus,
} from "@/hook/useSpectatorSocket";

interface SpectatorChatPanelProps {
  status: SpectatorStatus;
  messages: SpectatorChatMessage[];
  notice: SpectatorChatNotice | null;
  canSend: boolean;
  onSend: (message: string) => boolean;
}

function getChatStatus(status: SpectatorStatus, canSend: boolean) {
  if (status === "connecting" || status === "reconnecting") {
    return "Connecting to chat…";
  }
  if (status === "connected" && canSend) {
    return "Chat is live";
  }
  if (status === "error") {
    return "Chat unavailable";
  }
  return "Chat disconnected";
}

export function SpectatorChatPanel({
  status,
  messages,
  notice,
  canSend,
  onSend,
}: SpectatorChatPanelProps) {
  const [draft, setDraft] = useState("");

  const handleSubmit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const message = draft.trim();
    if (message && canSend && onSend(message)) {
      setDraft("");
    }
  };

  return (
    <section
      className="rounded-xl border border-gray-700/40 bg-gray-800/60 p-4"
      aria-label="Spectator chat"
    >
      <div className="flex items-center justify-between gap-3">
        <h2 className="text-lg font-semibold text-white">Spectator Chat</h2>
        <span
          className="text-xs text-gray-400"
          role="status"
          aria-live="polite"
          data-testid="chat-connection-status"
        >
          {getChatStatus(status, canSend)}
        </span>
      </div>

      {notice && (
        <p
          className={`mt-3 rounded-lg border px-3 py-2 text-sm ${
            notice.kind === "rejected"
              ? "border-red-500/30 bg-red-500/10 text-red-300"
              : "border-amber-500/30 bg-amber-500/10 text-amber-200"
          }`}
          role={notice.kind === "rejected" ? "alert" : "status"}
          aria-live="polite"
        >
          {notice.message}
        </p>
      )}

      <ol
        className="mt-4 flex max-h-80 min-h-32 flex-col gap-3 overflow-y-auto rounded-lg border border-gray-700/30 bg-gray-900/40 p-3"
        aria-label="Chat messages"
        aria-live="polite"
        aria-relevant="additions"
      >
        {messages.length === 0 ? (
          <li className="m-auto text-center text-sm text-gray-500">
            Messages will appear here.
          </li>
        ) : (
          messages.map((message) => (
            <li key={message.id} className="min-w-0 text-sm">
              <div className="flex items-baseline justify-between gap-3">
                <span className="truncate font-semibold text-teal-200">{message.user}</span>
                <time
                  className="shrink-0 text-xs text-gray-500"
                  dateTime={new Date(message.receivedAt).toISOString()}
                >
                  {new Date(message.receivedAt).toLocaleTimeString([], {
                    hour: "2-digit",
                    minute: "2-digit",
                  })}
                </time>
              </div>
              <p className="mt-1 break-words text-gray-200">{message.message}</p>
            </li>
          ))
        )}
      </ol>

      <form className="mt-3 flex gap-2" onSubmit={handleSubmit}>
        <label className="sr-only" htmlFor="spectator-chat-message">
          Write a chat message
        </label>
        <input
          id="spectator-chat-message"
          className="min-w-0 flex-1 rounded-lg border border-gray-700/50 bg-gray-900/70 px-3 py-2 text-sm text-white placeholder:text-gray-500 focus:border-teal-400 focus:outline-none focus:ring-1 focus:ring-teal-400"
          type="text"
          value={draft}
          placeholder={canSend ? "Write a message…" : "Chat reconnecting…"}
          onChange={(event) => setDraft(event.target.value)}
        />
        <button
          type="submit"
          className="rounded-lg bg-gradient-to-r from-teal-500 to-blue-700 px-4 py-2 text-sm font-semibold text-white transition-colors hover:from-teal-600 hover:to-blue-800 disabled:cursor-not-allowed disabled:opacity-50"
          disabled={!canSend || !draft.trim()}
        >
          Send
        </button>
      </form>
    </section>
  );
}
