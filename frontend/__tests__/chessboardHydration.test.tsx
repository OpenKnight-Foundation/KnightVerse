import React from "react";
import { act, fireEvent, within } from "@testing-library/react";
import { hydrateRoot, type Root } from "react-dom/client";
import { renderToString } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import ChessboardComponent from "@/components/chess/ChessboardComponent";
import { GamePreferencesProvider } from "@/context/GamePreferencesContext";
import { BoardThemeProvider } from "@/context/ThemeContext";
import { AuthProvider } from "@/context/authContext";

// The eager 2D board must hydrate without replacing the server markup, then
// accept a move without waiting for the optional 3D renderer or chart chunks.
describe("eager 2D board hydration", () => {
  it("hydrates the server placeholder and remains immediately interactive", async () => {
    const onDrop = vi.fn(() => true);
    const recoverableError = vi.fn();
    const board = (
      <AuthProvider>
        <BoardThemeProvider>
          <GamePreferencesProvider>
            <ChessboardComponent position="start" onDrop={onDrop} />
          </GamePreferencesProvider>
        </BoardThemeProvider>
      </AuthProvider>
    );
    const container = document.createElement("div");
    document.body.appendChild(container);
    let root: Root | undefined;
    try {
      // Simulate server render, then hydrate with browser globals restored.
      vi.stubGlobal("window", undefined);
      try {
        container.innerHTML = renderToString(board);
      } finally {
        vi.unstubAllGlobals();
      }
      expect(container).toHaveTextContent("Initializing chessboard...");
      await act(async () => {
        root = hydrateRoot(container, board, { onRecoverableError: recoverableError });
      });
      expect(recoverableError).not.toHaveBeenCalled();
      expect(within(container).getAllByRole("gridcell")).toHaveLength(64);
      fireEvent.click(within(container).getByLabelText(/^e2, White Pawn/));
      fireEvent.click(within(container).getByLabelText(/^e4, empty/));
      expect(onDrop).toHaveBeenCalledWith({ sourceSquare: "e2", targetSquare: "e4" });
    } finally {
      await act(async () => root?.unmount());
      container.remove();
      vi.unstubAllGlobals();
    }
  });
});
