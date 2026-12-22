
"use client";

import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import Link from "next/link";
import dynamic from "next/dynamic";
import { LoadingSkeleton } from "@/components/ui/LoadingSkeleton";
import { useParams } from "next/navigation";
import { Chess } from "chess.js";
import {
  GameHistoryPGNViewer,
  MOCK_PGN,
} from "@/components/chess/GameHistoryPGNViewer";
import { PgnExportArchive } from "@/components/chess/PgnExportArchive";
import GameReviewSummary, {
  type MoveClass,
} from "@/components/chess/GameReviewSummary";
import type { EvaluatedPly } from "@/components/chess/CentipawnAdvantageChart";
import { analyseGame, type GameAnalysis } from "@/lib/gameAnalysis";
import { useGameShortcuts } from "@/hook/useGameShortcuts";
import { ShortcutsHelpDialog } from "@/components/ShortcutsHelpDialog";
import { GameChatPanel } from "@/components/GameChatPanel";

const CentipawnAdvantageChart = dynamic(
  () => import("@/components/chess/CentipawnAdvantageChart"),
  {
    ssr: false,
    loading: () => (
      <div role="status" aria-label="Loading evaluation chart">
        <LoadingSkeleton className="h-[240px] w-full" />
      </div>
    ),
  },
);

/**
 * Game Review Page (FE-120, Issue #1361)
 *
 * Provides a post-game review interface by combining the PGN replay viewer,
 * centipawn advantage chart, review summary, and PGN export/archive tools.
 *
 * The game's PGN is retrieved from sessionStorage, where PlayGameEngine
 * stores it when a game ends. If the stored PGN is missing or inaccessible,
 * the page falls back to a mock game for demonstration purposes.
 *
 * Per-move evaluations (BE-179) come from the server's stored analysis when
 * available, otherwise from a browser-side Stockfish pass (lib/gameAnalysis).
 *
 * Features:
 * - Replays completed games from their PGN notation.
 * - Parses move history for the evaluation chart.
 * - Tracks the currently selected move in the review interface.
 * - Displays a summary of player accuracy and move classifications.
 * - Provides PGN export and archive functionality.
 */

// Prefix used to associate stored PGN data with a specific game.
const REVIEW_STORAGE_PREFIX = "knightverse:review:";

// Default move-classification counts used until game analysis is available.
const ZERO_COUNTS: Record<MoveClass, number> = {
  brilliant: 0,
  great: 0,
  best: 0,
  inaccuracy: 0,
  mistake: 0,
  blunder: 0,
};

/**
 * Renders the review interface for a completed chess game.
 *
 * Reads the game ID from the route, loads the corresponding PGN from
 * sessionStorage, parses its move history, and passes the data to the
 * relevant review components.
 */
export default function GameReviewPage() {
  const params = useParams<{ id: string }>();
  const gameId = params?.id ?? "unknown";

  const [pgn, setPgn] = useState<string>("");
  const [activePly, setActivePly] = useState(0);
  const [orientation, setOrientation] = useState<"white" | "black">("white");
  const [helpOpen, setHelpOpen] = useState(false);
  const [chatOpen, setChatOpen] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);
  const chatInputRef = useRef<HTMLInputElement>(null);
  const replayControlsRef = useRef<{
    stepBack: () => void;
    stepForward: () => void;
  } | null>(null);

  // Load the saved PGN when the game ID changes.
  // Fall back to the mock game if storage is unavailable or no PGN is saved.
  useEffect(() => {
    if (!gameId || gameId === "unknown") {
      setPgn(MOCK_PGN);
      return;
    }

    try {
      const storedPgn = sessionStorage.getItem(
        `${REVIEW_STORAGE_PREFIX}${gameId}`,
      );

      setPgn(
        storedPgn && storedPgn.trim().length > 0 ? storedPgn : MOCK_PGN,
      );
    } catch {
      // Handle restricted storage access without preventing the review page
      // from rendering.
      setPgn(MOCK_PGN);
    }
  }, [gameId]);

  // BE-179: real per-move evaluations — server analysis first, otherwise the
  // bundled Stockfish worker analyses the game in the browser.
  const [analysis, setAnalysis] = useState<GameAnalysis | null>(null);
  const [analysisState, setAnalysisState] = useState<"idle" | "running" | "done" | "failed">("idle");
  const [progress, setProgress] = useState<{ done: number; total: number } | null>(null);

  useEffect(() => {
    if (!pgn) return;
    const controller = new AbortController();
    setAnalysis(null);
    setProgress(null);
    setAnalysisState("running");
    analyseGame({
      gameId,
      pgn,
      signal: controller.signal,
      onProgress: (done, total) => {
        if (!controller.signal.aborted) setProgress({ done, total });
      },
    }).then((result) => {
      if (controller.signal.aborted) return;
      setAnalysis(result);
      setAnalysisState(result ? "done" : "failed");
    });
    return () => controller.abort();
  }, [gameId, pgn]);

  // Until evaluations arrive, show the move list with neutral evaluations.
  const plies: EvaluatedPly[] = useMemo(() => {
    if (analysis) return analysis.plies;
    if (!pgn) return [];
    try {
      const game = new Chess();
      game.loadPgn(pgn);
      return [
        { plyIndex: 0, evaluation: null },
        ...game.history().map((san, index) => ({
          plyIndex: index + 1,
          evaluation: null,
          san,
        })),
      ];
    } catch {
      // Return an empty move list when the PGN is invalid or cannot be parsed.
      return [];
    }
  }, [pgn, analysis]);

  const handleControlsChange = useCallback(
    (controls: { stepBack: () => void; stepForward: () => void }) => {
      replayControlsRef.current = controls;
    },
    [],
  );

  const openChat = useCallback(() => {
    setChatOpen(true);
    requestAnimationFrame(() => chatInputRef.current?.focus());
  }, []);

  const showResignNotice = useCallback(() => {
    setNotice("Resign is only available during a live game.");
  }, []);

  useGameShortcuts({
    flipBoard: () => setOrientation((prev) => (prev === "white" ? "black" : "white")),
    stepBack: () => replayControlsRef.current?.stepBack(),
    stepForward: () => replayControlsRef.current?.stepForward(),
    openChat,
    resign: showResignNotice,
    help: () => setHelpOpen((prev) => !prev),
  });

  useEffect(() => {
    if (!notice) return;
    const id = setTimeout(() => setNotice(null), 3000);
    return () => clearTimeout(id);
  }, [notice]);

  return (
    <main
      className="min-h-screen p-4 text-white md:p-8"
      aria-label="Game review"
    >
      <div className="mx-auto max-w-5xl space-y-6">
        {/* Page heading and navigation back to the game lobby. */}
        <header className="flex items-center justify-between gap-4">
          <div>
            <h1 className="bg-gradient-to-r from-teal-400 to-blue-500 bg-clip-text text-3xl font-extrabold text-transparent">
              Game Review
            </h1>

            <p className="mt-1 text-sm text-gray-400">
              Replay, analyse and export game {gameId.slice(0, 12)}
            </p>
          </div>

          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={() => setOrientation((prev) => (prev === "white" ? "black" : "white"))}
              aria-label="Flip board orientation"
              className="rounded-lg border border-gray-700 px-3 py-2 text-sm text-gray-300 hover:bg-gray-800 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-teal-400"
            >
              Flip
            </button>
            <button
              type="button"
              onClick={openChat}
              aria-label="Open game chat"
              className="rounded-lg border border-gray-700 px-3 py-2 text-sm text-gray-300 hover:bg-gray-800 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-teal-400"
            >
              Chat
            </button>
            <button
              type="button"
              onClick={() => setHelpOpen(true)}
              aria-label="Keyboard shortcuts help"
              className="rounded-lg border border-gray-700 px-3 py-2 text-sm text-gray-300 hover:bg-gray-800 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-teal-400"
            >
              ?
            </button>
            <Link
              href="/"
              className="text-sm text-gray-400 transition-colors hover:text-white focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-teal-400"
            >
              Back to Lobby
            </Link>
          </div>
        </header>

        {notice && (
          <p className="text-xs text-yellow-300" role="status">
            {notice}
          </p>
        )}

        {/* Interactive replay of the selected game's PGN. */}
        <section
          className="rounded-2xl border border-gray-700/50 bg-gray-900/60 p-4"
          aria-label="Game replay"
        >
          <GameHistoryPGNViewer
            pgn={pgn || MOCK_PGN}
            orientation={orientation}
            enableKeyboardNavigation={false}
            onControlsChange={handleControlsChange}
          />
        </section>

        {/* Move-by-move evaluation visualization. */}
        <section
          className="rounded-2xl border border-gray-700/50 bg-gray-900/60 p-4"
          aria-labelledby="evaluation-heading"
        >
          <h2
            id="evaluation-heading"
            className="mb-3 text-sm font-semibold text-gray-300"
          >
            Evaluation
          </h2>
          <p className="mb-2 text-xs text-gray-500" role="status" aria-live="polite">
            {analysisState === "running" &&
              (progress
                ? `Analysing with Stockfish… ${progress.done}/${progress.total} positions`
                : "Loading engine analysis…")}
            {analysisState === "done" &&
              (analysis?.source === "server"
                ? "Server engine analysis"
                : "Analysed in your browser with Stockfish (depth 10)")}
            {analysisState === "failed" && "Engine analysis is unavailable for this game."}
          </p>

          {plies.length > 0 ? (
            <CentipawnAdvantageChart
              plies={plies}
              activePly={activePly}
              onPlySelect={setActivePly}
            />
          ) : (
            <p className="text-sm text-gray-500">
              Evaluation data is not available for this game yet.
            </p>
          )}
        </section>

        {/* Player accuracy and move-classification summary. */}
        <section aria-label="Game review summary">
          <GameReviewSummary
            whiteAccuracy={analysis?.whiteAccuracy ?? 0}
            blackAccuracy={analysis?.blackAccuracy ?? 0}
            counts={analysis?.counts ?? ZERO_COUNTS}
          />
        </section>

        {/* Export or archive the PGN associated with the current game. */}
        <section
          className="rounded-2xl border border-gray-700/50 bg-gray-900/60 p-4"
          aria-label="PGN export and archive"
        >
          <PgnExportArchive
            gameId={gameId}
            pgnContent={pgn || MOCK_PGN}
          />
        </section>
      </div>

      <ShortcutsHelpDialog
        open={helpOpen}
        onClose={() => setHelpOpen(false)}
      />
      <GameChatPanel
        ref={chatInputRef}
        open={chatOpen}
        onClose={() => setChatOpen(false)}
      />
    </main>
  );
}
