"use client";

import React, {
  useState,
  useRef,
  useCallback,
  useEffect,
  useMemo,
  WheelEvent,
  MouseEvent as ReactMouseEvent,
  TouchEvent as ReactTouchEvent,
} from "react";
import { FaTrophy, FaChessKnight, FaEye } from "react-icons/fa";

/* eslint-disable jsx-a11y/no-noninteractive-element-interactions -- The bracket canvas is the intentional pointer drag surface. */
/* eslint-disable jsx-a11y/no-noninteractive-tabindex -- The bracket canvas is focusable for accessible interaction. */

// ── Types ─────────────────────────────────────────────────────────────────────

// Lifecycle of a single match. "Pending" and "Upcoming" are styled identically;
// "Checkmate", "Draw" and "Forfeit" are the three ways a match can finish.
export type MatchStatus =
  | "Upcoming"
  | "Ongoing"
  | "Checkmate"
  | "Draw"
  | "Forfeit"
  | "Pending";

export type TournamentStatus = "Registration" | "InProgress" | "Completed";
// Swiss has no bracket tree, so it renders as a standings table instead.
export type BracketFormat = "SingleElimination" | "DoubleElimination" | "Swiss";

export interface Participant {
  id: string;
  wallet_address: string;
  display_name: string;
  elo: number;
  /** Tournament seed (1 = top seed), shown as "#seed" next to the name. */
  seed: number;
}

export interface BracketMatch {
  id: string;
  /** Round number (1-indexed). */
  round: number;
  /** Position of the match within its round; used for vertical ordering. */
  match_number: number;
  /** Null means the slot is not filled yet and is shown as "TBD". */
  player1_id: string | null;
  player2_id: string | null;
  winner_id: string | null;
  status: MatchStatus;
  /** ISO timestamp or null. */
  scheduled_at: string | null;
  completed_at: string | null;
  /** Whether this match is the user's own active match. */
  isUserMatch?: boolean;
}

export interface TournamentBracket {
  id: string;
  name: string;
  format: BracketFormat;
  status: TournamentStatus;
  participants: Participant[];
  matches: BracketMatch[];
  total_rounds: number;
  winner_id: string | null;
  created_at: string;
  started_at: string | null;
  completed_at: string | null;
}

interface TournamentBracketViewerProps {
  bracket: TournamentBracket;
  /**
   * Current viewer's participant ID. Used to auto-scroll to the user's match
   * and highlight it.
   */
  currentUserId?: string;
  /**
   * Called when the user clicks "Spectate" on an ongoing match.
   * Receives the match ID.
   */
  onSpectate?: (matchId: string) => void;
  className?: string;
}

// ── Constants ─────────────────────────────────────────────────────────────────

/** Card pixel dimensions */
const CARD_W = 176;
const CARD_H = 72;
// Horizontal space between round columns.
const COL_GAP = 56;
// Vertical gap between cards in round 1; later rounds scale from this.
const ROW_BASE_GAP = 16;

// Card border/background per match status. "Ongoing" pulses to draw attention.
const STATUS_STYLES: Record<MatchStatus, string> = {
  Upcoming: "border-gray-700/50 bg-gray-800/40",
  Pending: "border-gray-700/50 bg-gray-800/40",
  Ongoing: "border-yellow-500/60 bg-yellow-900/15 animate-pulse",
  Checkmate: "border-teal-500/50 bg-teal-900/10",
  Draw: "border-blue-500/50 bg-blue-900/10",
  Forfeit: "border-red-500/40 bg-red-900/10",
};

// Small status pill shown at the top of each card.
const STATUS_BADGE: Record<MatchStatus, string> = {
  Upcoming: "bg-gray-700 text-gray-400",
  Pending: "bg-gray-700 text-gray-400",
  Ongoing: "bg-yellow-500/20 text-yellow-300 border border-yellow-500/40",
  Checkmate: "bg-teal-500/20 text-teal-300 border border-teal-500/40",
  Draw: "bg-blue-500/20 text-blue-300 border border-blue-500/40",
  Forfeit: "bg-red-500/20 text-red-300 border border-red-500/40",
};

// Pill shown next to the tournament name in the header.
const TOURNAMENT_STATUS_BADGE: Record<TournamentStatus, string> = {
  Registration: "bg-blue-500/20 text-blue-300 border-blue-500/30",
  InProgress: "bg-yellow-500/20 text-yellow-300 border-yellow-500/30",
  Completed: "bg-teal-500/20 text-teal-300 border-teal-500/30",
};

// ── Helpers ───────────────────────────────────────────────────────────────────

// Looks up a participant by id. Returns undefined for a null id (empty slot)
// or an id that isn't in the participant list.
function getParticipant(
  bracket: TournamentBracket,
  id: string | null,
): Participant | undefined {
  if (!id) return undefined;
  return bracket.participants.find((p) => p.id === id);
}

// Column heading for a round, counted back from the last round. Earlier rounds
// fall back to "Round N". "Quarter-finals" only applies when there are more
// than 3 rounds, so a 3-round bracket reads Round 1 / Semi-finals / Final.
function roundLabel(round: number, totalRounds: number): string {
  if (round === totalRounds) return "Final";
  if (round === totalRounds - 1) return "Semi-finals";
  if (round === totalRounds - 2 && totalRounds > 3) return "Quarter-finals";
  return `Round ${round}`;
}

// ── MatchCard ─────────────────────────────────────────────────────────────────

interface MatchCardProps {
  match: BracketMatch;
  bracket: TournamentBracket;
  onSpectate?: (matchId: string) => void;
  /** Draws the highlight ring and "Your match" tag. */
  isUserMatch: boolean;
  /** Attached only to the user's active match so the canvas can scroll to it. */
  cardRef?: React.Ref<HTMLDivElement>;
}

// One match: status badge, the two players (seed + name) and an optional
// "Watch" button for live matches.
function MatchCard({
  match,
  bracket,
  onSpectate,
  isUserMatch,
  cardRef,
}: MatchCardProps) {
  const p1 = getParticipant(bracket, match.player1_id);
  const p2 = getParticipant(bracket, match.player2_id);

  // Text style for a player row:
  // - empty slot: dim italic placeholder
  // - winner: bold teal
  // - loser of a decided game (checkmate/forfeit): struck through
  // - otherwise (not played yet, ongoing, or a draw): normal white
  const rowClass = (playerId: string | null) => {
    if (!playerId) return "text-gray-600 italic";
    if (match.winner_id === playerId) return "text-teal-300 font-bold";
    if (match.status === "Checkmate" || match.status === "Forfeit")
      return "text-gray-500 line-through";
    return "text-white";
  };

  // Spectating only makes sense for a live match, and only when the parent
  // supplied a handler.
  const canSpectate = match.status === "Ongoing" && onSpectate;

  return (
    <div
      ref={cardRef}
      className={`relative rounded-xl border p-2.5 text-xs transition-all duration-200
        ${STATUS_STYLES[match.status]}
        ${isUserMatch ? "ring-2 ring-indigo-500 ring-offset-1 ring-offset-gray-900" : ""}
      `}
      // Fixed width keeps columns aligned; minHeight lets content grow.
      style={{ width: CARD_W, minHeight: CARD_H }}
      data-testid={`match-card-${match.id}`}
    >
      {/* Status badge */}
      <div className="mb-1.5 flex items-center justify-between gap-1">
        <span
          className={`rounded-full px-1.5 py-0.5 text-[10px] font-semibold ${STATUS_BADGE[match.status]}`}
        >
          {match.status}
        </span>
        {isUserMatch && (
          <span className="rounded-full bg-indigo-500/20 px-1.5 py-0.5 text-[10px] font-semibold text-indigo-300">
            Your match
          </span>
        )}
      </div>

      {/* Players */}
      <div
        className={`truncate border-b border-gray-700/40 py-0.5 ${rowClass(match.player1_id)}`}
      >
        {p1 ? `#${p1.seed} ${p1.display_name}` : "TBD"}
      </div>
      <div className={`truncate py-0.5 ${rowClass(match.player2_id)}`}>
        {p2 ? `#${p2.seed} ${p2.display_name}` : "TBD"}
      </div>

      {/* Spectate button */}
      {canSpectate && (
        <button
          type="button"
          onClick={() => onSpectate(match.id)}
          className="absolute right-2 top-2 flex items-center gap-1 rounded-lg bg-yellow-500/20 px-1.5 py-0.5
                     text-[10px] font-semibold text-yellow-300 hover:bg-yellow-500/40 transition-colors"
          aria-label={`Spectate match ${match.id}`}
        >
          <FaEye className="text-[9px]" />
          Watch
        </button>
      )}
    </div>
  );
}

// ── Swiss standings table ─────────────────────────────────────────────────────

// Swiss has no elimination tree, so players are ranked in a table instead.
// Ranking: most wins first, ties broken by better (lower) seed.
// Only wins are counted: a draw gives no points to either player here, so this
// is a simplified standing, not full Swiss scoring (1 / 0.5 / 0).
function SwissStandings({ bracket }: { bracket: TournamentBracket }) {
  // Tally wins per participant id.
  const wins: Record<string, number> = {};
  for (const m of bracket.matches) {
    if (m.winner_id) wins[m.winner_id] = (wins[m.winner_id] ?? 0) + 1;
  }

  const rows = bracket.participants
    .map((p) => ({ participant: p, wins: wins[p.id] ?? 0 }))
    .sort((a, b) => b.wins - a.wins || a.participant.seed - b.participant.seed);

  return (
    // Horizontal scroll wrapper keeps the table usable on narrow screens.
    <div className="overflow-x-auto">
      <table className="w-full min-w-[360px] text-sm text-left">
        <thead>
          <tr className="border-b border-gray-700 text-xs uppercase tracking-wider text-gray-400">
            <th className="py-2 pr-4">Rank</th>
            <th className="py-2 pr-4">Player</th>
            <th className="py-2 pr-4">ELO</th>
            <th className="py-2">Wins</th>
          </tr>
        </thead>
        <tbody>
          {rows.map((r, i) => (
            <tr
              key={r.participant.id}
              // The tournament winner's row is highlighted in teal.
              className={`border-b border-gray-800 ${
                bracket.winner_id === r.participant.id
                  ? "text-teal-300"
                  : "text-gray-300"
              }`}
            >
              <td className="py-2 pr-4 font-mono">
                {bracket.winner_id === r.participant.id && (
                  <FaTrophy className="mr-1 inline text-yellow-400" />
                )}
                {i + 1}
              </td>
              <td className="py-2 pr-4 font-semibold">
                {r.participant.display_name}
              </td>
              <td className="py-2 pr-4 text-gray-400">{r.participant.elo}</td>
              <td className="py-2 font-mono">{r.wins}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

// ── Pan-and-zoom bracket canvas ───────────────────────────────────────────────

interface BracketCanvasProps {
  bracket: TournamentBracket;
  currentUserId?: string;
  onSpectate?: (matchId: string) => void;
}

// Draws the elimination bracket as one column per round inside a fixed-height
// viewport. The columns live in an inner div that is moved and scaled with a
// CSS transform (translate + scale), driven by mouse drag, wheel, touch drag,
// pinch, and the +/-/reset buttons.
function BracketCanvas({
  bracket,
  currentUserId,
  onSpectate,
}: BracketCanvasProps) {
  const containerRef = useRef<HTMLDivElement>(null);
  const innerRef = useRef<HTMLDivElement>(null);

  // transform state
  // offset = pan position in px; scale = zoom factor (clamped to 0.3 - 2.5).
  // Initial offset leaves a 32px margin around the bracket.
  const [offset, setOffset] = useState({ x: 32, y: 32 });
  const [scale, setScale] = useState(1);
  // Drag state lives in refs, not state, so tracking the pointer doesn't cause
  // a re-render on every event (the offset update does that already).
  const dragging = useRef(false);
  const lastPos = useRef({ x: 0, y: 0 });
  // touch pinch
  // Distance between two fingers on the previous touchmove; null when not pinching.
  const lastPinchDist = useRef<number | null>(null);

  // ref for the user's active match card
  const userMatchRef = useRef<HTMLDivElement | null>(null);

  // Sorted list of distinct round numbers, one per column.
  const rounds = useMemo(
    () =>
      Array.from(new Set(bracket.matches.map((m) => m.round))).sort(
        (a, b) => a - b,
      ),
    [bracket.matches],
  );

  // Group matches by round
  const byRound = useMemo(() => {
    const map: Record<number, BracketMatch[]> = {};
    for (const m of bracket.matches) {
      (map[m.round] ??= []).push(m);
    }
    // Sort each round by match_number
    for (const r of Object.keys(map)) {
      map[Number(r)].sort((a, b) => a.match_number - b.match_number);
    }
    return map;
  }, [bracket.matches]);

  // Find user's match
  // The first match the user is in that hasn't finished (live or upcoming).
  // This is the one the view centers on; it's undefined for spectators and for
  // players who are eliminated or whose games are all complete.
  const userMatch = useMemo(
    () =>
      currentUserId
        ? bracket.matches.find(
            (m) =>
              (m.player1_id === currentUserId ||
                m.player2_id === currentUserId) &&
              (m.status === "Ongoing" || m.status === "Upcoming"),
          )
        : undefined,
    [bracket.matches, currentUserId],
  );

  // Auto-scroll to user's active match
  // Pans so the user's match card sits in the center of the viewport. The card's
  // on-screen position is measured with getBoundingClientRect (which already
  // includes the current offset), so the result is added to the current offset.
  // Runs only when the active match changes (not on every pan), which is why the
  // exhaustive-deps rule is disabled. Note CARD_W/CARD_H are unscaled, so the
  // centering is exact only at scale 1.
  useEffect(() => {
    if (!userMatchRef.current || !containerRef.current) return;
    const card = userMatchRef.current;
    const container = containerRef.current;
    const cardRect = card.getBoundingClientRect();
    const containerRect = container.getBoundingClientRect();
    const targetX =
      -(
        cardRect.left -
        containerRect.left -
        containerRect.width / 2 +
        CARD_W / 2
      ) + offset.x;
    const targetY =
      -(
        cardRect.top -
        containerRect.top -
        containerRect.height / 2 +
        CARD_H / 2
      ) + offset.y;
    setOffset({ x: targetX, y: targetY });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [userMatch?.id]);

  // ── Drag pan ──
  // Mouse down starts a drag; each move adds the pointer delta to the offset.
  // The handlers are also attached to onMouseLeave so a drag ends when the
  // pointer exits the canvas.
  const onMouseDown = useCallback((e: ReactMouseEvent) => {
    dragging.current = true;
    lastPos.current = { x: e.clientX, y: e.clientY };
  }, []);

  const onMouseMove = useCallback((e: ReactMouseEvent) => {
    if (!dragging.current) return;
    const dx = e.clientX - lastPos.current.x;
    const dy = e.clientY - lastPos.current.y;
    lastPos.current = { x: e.clientX, y: e.clientY };
    setOffset((o) => ({ x: o.x + dx, y: o.y + dy }));
  }, []);

  const onMouseUp = useCallback(() => {
    dragging.current = false;
  }, []);

  // ── Wheel zoom ──
  // Scroll down zooms out 10%, scroll up zooms in 10%, clamped to 0.3 - 2.5.
  // Zoom is anchored at the top-left of the content (transformOrigin "0 0"),
  // not at the cursor, so content shifts toward the corner while zooming.
  // NOTE: React registers wheel listeners as passive, so preventDefault() here
  // may be ignored (the page can still scroll) and log a console warning.
  const onWheel = useCallback((e: WheelEvent) => {
    e.preventDefault();
    const delta = e.deltaY > 0 ? 0.9 : 1.1;
    setScale((s) => Math.max(0.3, Math.min(2.5, s * delta)));
  }, []);

  // ── Touch pan / pinch-zoom ──
  // One finger pans like a mouse drag. Two fingers zoom by the ratio of the
  // current finger distance to the previous one.
  const onTouchStart = useCallback((e: ReactTouchEvent) => {
    if (e.touches.length === 1) {
      dragging.current = true;
      lastPos.current = { x: e.touches[0].clientX, y: e.touches[0].clientY };
    } else if (e.touches.length === 2) {
      const dx = e.touches[0].clientX - e.touches[1].clientX;
      const dy = e.touches[0].clientY - e.touches[1].clientY;
      lastPinchDist.current = Math.hypot(dx, dy);
    }
  }, []);

  const onTouchMove = useCallback((e: ReactTouchEvent) => {
    if (e.touches.length === 1 && dragging.current) {
      const dx = e.touches[0].clientX - lastPos.current.x;
      const dy = e.touches[0].clientY - lastPos.current.y;
      lastPos.current = { x: e.touches[0].clientX, y: e.touches[0].clientY };
      setOffset((o) => ({ x: o.x + dx, y: o.y + dy }));
    } else if (e.touches.length === 2 && lastPinchDist.current !== null) {
      const dx = e.touches[0].clientX - e.touches[1].clientX;
      const dy = e.touches[0].clientY - e.touches[1].clientY;
      const dist = Math.hypot(dx, dy);
      const ratio = dist / lastPinchDist.current;
      lastPinchDist.current = dist;
      setScale((s) => Math.max(0.3, Math.min(2.5, s * ratio)));
    }
  }, []);

  const onTouchEnd = useCallback(() => {
    dragging.current = false;
    lastPinchDist.current = null;
  }, []);

  // ── Zoom controls ──
  // Button equivalents of the wheel zoom (20% steps, same limits). Reset also
  // clears any pan, returning to the initial view.
  const zoomIn = () => setScale((s) => Math.min(2.5, s * 1.2));
  const zoomOut = () => setScale((s) => Math.max(0.3, s / 1.2));
  const resetView = () => {
    setScale(1);
    setOffset({ x: 32, y: 32 });
  };

  return (
    <div className="relative">
      {/* Zoom controls */}
      <div className="absolute right-3 top-3 z-10 flex flex-col gap-1">
        <button
          type="button"
          onClick={zoomIn}
          aria-label="Zoom in"
          className="flex h-7 w-7 items-center justify-center rounded-lg bg-gray-800 text-white hover:bg-gray-700 text-base font-bold shadow"
        >
          +
        </button>
        <button
          type="button"
          onClick={zoomOut}
          aria-label="Zoom out"
          className="flex h-7 w-7 items-center justify-center rounded-lg bg-gray-800 text-white hover:bg-gray-700 text-base font-bold shadow"
        >
          −
        </button>
        <button
          type="button"
          onClick={resetView}
          aria-label="Reset view"
          className="flex h-7 w-7 items-center justify-center rounded-lg bg-gray-800 text-gray-400 hover:bg-gray-700 text-xs shadow"
        >
          ⌂
        </button>
      </div>

      {/* Scrollable canvas */}
      {/* Fixed-height viewport that clips the bracket. touchAction "none" stops
          the browser's own touch scrolling/zooming so our handlers get the
          gestures; userSelect "none" avoids text selection while dragging.
          The cursor reads dragging.current during render, so it only updates
          when something else triggers a render (panning does). */}
      <div
        ref={containerRef}
        role="region"
        aria-label="Tournament bracket canvas"
        tabIndex={0}
        className="relative overflow-hidden rounded-xl border border-gray-800 bg-gray-950"
        style={{
          height: 480,
          touchAction: "none",
          userSelect: "none",
          cursor: dragging.current ? "grabbing" : "grab",
        }}
        onMouseDown={onMouseDown}
        onMouseMove={onMouseMove}
        onMouseUp={onMouseUp}
        onMouseLeave={onMouseUp}
        onWheel={onWheel}
        onTouchStart={onTouchStart}
        onTouchMove={onTouchMove}
        onTouchEnd={onTouchEnd}
      >
        {/* Movable layer: all round columns side by side, transformed as a unit.
            transformOrigin "0 0" makes scaling grow from the top-left. */}
        <div
          ref={innerRef}
          style={{
            transform: `translate(${offset.x}px, ${offset.y}px) scale(${scale})`,
            transformOrigin: "0 0",
            display: "flex",
            gap: COL_GAP,
            alignItems: "flex-start",
            padding: 8,
          }}
        >
          {rounds.map((round, colIdx) => {
            const matches = byRound[round] ?? [];
            // Vertical gap grows exponentially per round for single-elimination
            // (16, 32, 64, ...) so later-round cards spread out toward the middle
            // of the matches that feed them. Double elimination uses a flat gap
            // instead. This is spacing only: there are no connector lines, and
            // cards are not vertically centered between their feeder matches.
            const rowGap =
              bracket.format === "DoubleElimination"
                ? ROW_BASE_GAP * 2
                : ROW_BASE_GAP * Math.pow(2, colIdx);

            return (
              <div
                key={round}
                style={{
                  display: "flex",
                  flexDirection: "column",
                  gap: rowGap,
                  alignItems: "center",
                }}
              >
                {/* Column heading (Round 1, Semi-finals, Final, ...) */}
                <span
                  className="mb-2 text-[10px] font-semibold uppercase tracking-widest text-gray-500"
                  style={{ width: CARD_W, textAlign: "center" }}
                >
                  {roundLabel(round, bracket.total_rounds)}
                </span>
                {matches.map((m) => {
                  // Highlight every match the user plays in (past, live or future)...
                  const isUserMatch = !!(
                    currentUserId &&
                    (m.player1_id === currentUserId ||
                      m.player2_id === currentUserId)
                  );
                  return (
                    <MatchCard
                      key={m.id}
                      match={m}
                      bracket={bracket}
                      onSpectate={onSpectate}
                      isUserMatch={isUserMatch}
                      // ...but attach the scroll-target ref only to the single
                      // active match found by `userMatch`.
                      cardRef={
                        isUserMatch && m.id === userMatch?.id
                          ? userMatchRef
                          : undefined
                      }
                    />
                  );
                })}
              </div>
            );
          })}
        </div>
      </div>

      <p className="mt-1.5 text-center text-[10px] text-gray-600">
        Drag to pan · Scroll / pinch to zoom
      </p>
    </div>
  );
}

// ── Main component ────────────────────────────────────────────────────────────

/**
 * TournamentBracketViewer
 *
 * Responsive, pan-and-zoom capable bracket visualization supporting Single
 * Elimination, Double Elimination, and Swiss formats with real-time match
 * status indicators and click-to-spectate integration.
 *
 * @example
 *   <TournamentBracketViewer
 *     bracket={tournamentData}
 *     currentUserId={myParticipantId}
 *     onSpectate={(matchId) => router.push(`/watch/${matchId}`)}
 *   />
 */
export function TournamentBracketViewer({
  bracket,
  currentUserId,
  onSpectate,
  className = "",
}: TournamentBracketViewerProps) {
  // Elimination formats get the pan/zoom canvas; Swiss gets the standings table.
  const isElimination =
    bracket.format === "SingleElimination" ||
    bracket.format === "DoubleElimination";

  return (
    <div
      className={`text-white ${className}`}
      data-testid="tournament-bracket-viewer"
    >
      {/* Header */}
      <div className="mb-5 flex flex-wrap items-center gap-3">
        <FaChessKnight className="text-xl text-teal-400" />
        <h2 className="bg-gradient-to-r from-teal-400 to-blue-500 bg-clip-text text-2xl font-extrabold tracking-tight text-transparent">
          {bracket.name}
        </h2>
        <span
          className={`rounded-full border px-3 py-1 text-xs font-semibold ${TOURNAMENT_STATUS_BADGE[bracket.status]}`}
        >
          {bracket.status}
        </span>
        {/* Turns the enum value into words: "SingleElimination" -> "Single Elimination" */}
        <span className="text-xs text-gray-500">
          {bracket.format.replace(/([A-Z])/g, " $1").trim()}
        </span>
        <span className="ml-auto text-xs text-gray-500">
          {bracket.participants.length} players
        </span>
      </div>

      {/* Champion banner */}
      {/* Shown only once the tournament is finished and a winner is recorded. */}
      {bracket.status === "Completed" && bracket.winner_id && (
        <div className="mb-5 flex items-center gap-3 rounded-2xl border border-yellow-500/30 bg-gradient-to-r from-yellow-500/10 to-teal-500/10 p-4">
          <FaTrophy className="text-2xl text-yellow-400" />
          <div>
            <p className="text-xs uppercase tracking-widest text-gray-400">
              Champion
            </p>
            <p className="text-lg font-bold text-yellow-300">
              {getParticipant(bracket, bracket.winner_id)?.display_name ??
                "Unknown"}
            </p>
          </div>
        </div>
      )}

      {/* Bracket or standings */}
      {isElimination ? (
        <BracketCanvas
          bracket={bracket}
          currentUserId={currentUserId}
          onSpectate={onSpectate}
        />
      ) : (
        <SwissStandings bracket={bracket} />
      )}

      {/* Participants */}
      {/* Roster in seed-as-given order; the current user's tile gets an indigo border. */}
      <div className="mt-8">
        <h3 className="mb-3 text-xs font-semibold uppercase tracking-widest text-gray-400">
          Participants ({bracket.participants.length})
        </h3>
        <div className="grid grid-cols-2 gap-2 sm:grid-cols-3 lg:grid-cols-4">
          {bracket.participants.map((p) => (
            <div
              key={p.id}
              className={`flex items-center gap-2 rounded-lg border bg-gray-800/50 px-3 py-2 text-xs
                ${currentUserId === p.id ? "border-indigo-500/60" : "border-gray-700/40"}`}
            >
              <span className="w-5 font-mono text-gray-500">#{p.seed}</span>
              <span className="truncate font-medium text-white">
                {p.display_name}
              </span>
              <span className="ml-auto text-gray-400">{p.elo}</span>
            </div>
          ))}
        </div>
      </div>
    </div>
  );
}

export default TournamentBracketViewer;
