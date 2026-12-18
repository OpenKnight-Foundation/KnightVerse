import { ImageResponse } from "next/og";
import type { NextRequest } from "next/server";

export const runtime = "edge";

interface GameResultSummary {
  whiteUsername: string;
  blackUsername: string;
  whiteRating: number;
  blackRating: number;
  resultText: string;
}

type JsonRecord = Record<string, unknown>;

const NIL_UUID = "00000000-0000-0000-0000-000000000000";
const DEFAULT_API_BASE = "http://localhost:8080";

function asRecord(value: unknown): JsonRecord | null {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? (value as JsonRecord)
    : null;
}

function getPath(value: unknown, path: string): unknown {
  return path.split(".").reduce<unknown>((current, key) => {
    const record = asRecord(current);
    return record === null ? undefined : record[key];
  }, value);
}

function normalize(value: unknown): string {
  return String(value ?? "")
    .trim()
    .toLowerCase()
    .replace(/[\s/]+/g, "_")
    .replace(/-/g, "_");
}

function isUuid(value: string): boolean {
  return /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(value);
}

function firstString(record: JsonRecord | null, paths: string[]): string | undefined {
  if (record === null) return undefined;
  for (const path of paths) {
    const value = getPath(record, path);
    if (typeof value === "string" && value.trim().length > 0) return value.trim();
  }
  return undefined;
}

function firstPlayerName(record: JsonRecord | null, paths: string[]): string | undefined {
  if (record === null) return undefined;
  for (const path of paths) {
    const value = getPath(record, path);
    if (typeof value === "string" && value.trim().length > 0 && !isUuid(value)) {
      return value.trim();
    }
  }
  return undefined;
}

function readNumber(value: unknown): number | undefined {
  if (typeof value === "number" && Number.isFinite(value)) return Math.round(value);

  const record = asRecord(value);
  if (record !== null) {
    for (const key of ["rating", "elo", "elo_rating", "value"]) {
      const nested = readNumber(record[key]);
      if (nested !== undefined) return nested;
    }
  }
  return undefined;
}

function firstNumber(record: JsonRecord | null, paths: string[]): number | undefined {
  if (record === null) return undefined;
  for (const path of paths) {
    const value = readNumber(getPath(record, path));
    if (value !== undefined) return value;
  }
  return undefined;
}

function getBackendBaseUrl(): string {
  const configured =
    process.env.NEXT_PUBLIC_API_URL ??
    process.env.NEXT_PUBLIC_BACKEND_URL ??
    process.env.BACKEND_URL ??
    DEFAULT_API_BASE;
  return configured.replace(/\/+$/, "") || DEFAULT_API_BASE;
}

async function fetchJson(url: string): Promise<unknown | null> {
  try {
    const response = await fetch(url);
    if (!response.ok) return null;
    return await response.json();
  } catch {
    return null;
  }
}

function looksLikeGame(record: JsonRecord): boolean {
  return [
    "id",
    "game_id",
    "status",
    "result",
    "white_player_id",
    "white_player",
    "whiteUsername",
    "white_username",
    "whiteRating",
    "white_rating",
    "resultText",
  ].some((key) => key in record);
}

function extractGame(payload: unknown): JsonRecord | null {
  const root = asRecord(payload);
  if (root === null) return null;
  if (looksLikeGame(root)) return root;

  const data = asRecord(root.data);
  if (data !== null) {
    const nested = asRecord(data.game);
    if (nested !== null && looksLikeGame(nested)) return nested;
    if (looksLikeGame(data)) return data;
  }

  const game = asRecord(root.game);
  return game !== null && looksLikeGame(game) ? game : null;
}

function formatResult(statusValue: unknown, resultValue: unknown): string {
  const status = normalize(statusValue);
  const result = normalize(resultValue);

  if (status === "waiting" || status === "waiting_for_opponent") return "Waiting for opponent";
  if (status === "aborted" || result === "aborted") return "Game aborted";

  switch (result) {
    case "white_win":
    case "white_wins":
    case "white":
    case "1_0":
      return "White wins";
    case "black_win":
    case "black_wins":
    case "black":
    case "0_1":
      return "Black wins";
    case "draw":
    case "drawn":
    case "1_2_1_2":
    case "half":
      return "Draw";
    case "completed":
    case "finished":
      return "Game completed";
    case "in_progress":
    case "ongoing":
    case "active":
    case "live":
      return status === "completed" ? "Game completed" : "Game in progress";
    default:
      return status === "completed" ? "Game completed" : "Game in progress";
  }
}

const playerDetails = (side: "white" | "black") => ({
  names: [
    `${side}Username`,
    `${side}_username`,
    `${side}_name`,
    `${side}PlayerUsername`,
    `${side}_player.username`,
    `${side}Player.username`,
    `${side}.username`,
    `players.${side}.username`,
    `player.${side}.username`,
    `${side}_player_name`,
    `${side}PlayerName`,
    `${side}_player`,
    `${side}Player`,
    side,
  ],
  ratings: [
    `${side}Rating`,
    `${side}_rating`,
    `${side}Elo`,
    `${side}_elo`,
    `${side}_rating_after`,
    `${side}_player.rating`,
    `${side}Player.rating`,
    `${side}.rating`,
    `players.${side}.rating`,
    `players.${side}.elo_rating`,
    `${side}_player.elo_rating`,
    `${side}Player.elo_rating`,
    `ratings.${side}`,
  ],
  ids: [
    `${side}_player_id`,
    `${side}PlayerId`,
    `${side}_id`,
    `${side}Id`,
    `${side}_player.id`,
    `${side}Player.id`,
    `${side}.id`,
    `players.${side}.id`,
    `${side}_player`,
    `${side}Player`,
    side,
  ],
});

async function fetchPlayer(
  baseUrl: string,
  game: JsonRecord,
  side: "white" | "black"
): Promise<{ username: string; rating: number }> {
  const paths = playerDetails(side);
  const fallbackName = side === "white" ? "White Player" : "Black Player";
  const username = firstPlayerName(game, paths.names) ?? fallbackName;
  const rating = firstNumber(game, paths.ratings) ?? 1500;

  const playerId = firstString(game, paths.ids);
  if (username !== fallbackName && rating !== 1500) {
    return { username, rating };
  }
  if (!playerId || playerId === NIL_UUID) {
    return { username, rating };
  }

  const root = asRecord(await fetchJson(`${baseUrl}/v1/players/${encodeURIComponent(playerId)}`));
  const data = asRecord(root?.data);
  const player = asRecord(data?.player) ?? asRecord(root?.player) ?? data ?? root;

  return {
    username:
      firstPlayerName(player, ["username", "name", "displayName", "display_name"]) ?? username,
    rating: firstNumber(player, ["elo_rating", "rating", "elo", "current_rating"]) ?? rating,
  };
}

async function fetchGameSummary(gameId: string): Promise<GameResultSummary | null> {
  if (!gameId) return null;

  const baseUrl = getBackendBaseUrl();
  const payload = await fetchJson(`${baseUrl}/v1/games/${encodeURIComponent(gameId)}`);
  const game = extractGame(payload);
  if (game === null) return null;

  const [white, black] = await Promise.all([
    fetchPlayer(baseUrl, game, "white"),
    fetchPlayer(baseUrl, game, "black"),
  ]);

  const explicitResult = firstString(game, [
    "resultText",
    "result_text",
    "outcomeText",
    "outcome_text",
  ]);
  const status = firstString(game, ["status", "game_status", "state"]);
  const result = firstString(game, ["result", "outcome"]);

  return {
    whiteUsername: white.username,
    blackUsername: black.username,
    whiteRating: white.rating,
    blackRating: black.rating,
    resultText: explicitResult ?? formatResult(status, result),
  };
}

/** Generates a 1200x630 OpenGraph share card for a finished/ongoing game. */
export async function GET(
  _req: NextRequest,
  { params }: { params: Promise<{ id: string }> }
) {
  const { id } = await params;
  const summary = await fetchGameSummary(id);

  if (!summary) {
    return new ImageResponse(
      (
        <div style={{ display: "flex", fontSize: 48, background: "#111", color: "#fff", width: "100%", height: "100%", alignItems: "center", justifyContent: "center" }}>
          KnightVerse
        </div>
      ),
      { width: 1200, height: 630 }
    );
  }

  return new ImageResponse(
    (
      <div style={{ display: "flex", flexDirection: "column", width: "100%", height: "100%", background: "#0f172a", color: "#fff", padding: 48, fontSize: 32 }}>
        <div style={{ display: "flex", justifyContent: "space-between" }}>
          <span>{summary.whiteUsername} ({summary.whiteRating})</span>
          <span>vs</span>
          <span>{summary.blackUsername} ({summary.blackRating})</span>
        </div>
        <div style={{ marginTop: "auto", fontSize: 40 }}>{summary.resultText}</div>
      </div>
    ),
    { width: 1200, height: 630 }
  );
}
