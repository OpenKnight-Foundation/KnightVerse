import type { Metadata } from "next";
import type { ReactNode } from "react";

type Props = { children: ReactNode; params: Promise<{ username: string }> };

type Profile = { username?: string; rating?: number; elo?: number; ratings?: Record<string, unknown> };

const API_BASE = process.env.NEXT_PUBLIC_API_URL ?? "http://localhost:3001";

function pickRating(p: Profile): number | undefined {
  const n = (v: unknown) => (typeof v === "number" && Number.isFinite(v) ? Math.round(v) : undefined);
  if (n(p.rating) !== undefined) return n(p.rating);
  if (n(p.elo) !== undefined) return n(p.elo);
  if (p.ratings && typeof p.ratings === "object") {
    for (const v of Object.values(p.ratings)) {
      const r = n(v) ?? n((v as { rating?: unknown })?.rating);
      if (r !== undefined) return r;
    }
  }
  return undefined;
}

async function getProfile(username: string): Promise<Profile | null> {
  try {
    const res = await fetch(`${API_BASE}/v1/players/${encodeURIComponent(username)}`, {
      headers: { Accept: "application/json" },
      signal: AbortSignal.timeout(1500),
      next: { revalidate: 60 },
    });
    if (!res.ok) return null;
    return (await res.json()) as Profile;
  } catch {
    return null;
  }
}

export async function generateMetadata({ params }: Props): Promise<Metadata> {
  const { username: raw } = await params;
  const username = decodeURIComponent(raw || "");
  const fallback: Metadata = {
    title: `${username || "Player"} | KnightVerse`,
    description: "View player profile and ratings on KnightVerse.",
  };
  if (!username) return fallback;
  const profile = await getProfile(username);
  if (!profile) return fallback;

  const name = profile.username || username;
  const rating = pickRating(profile);
  const description =
    rating !== undefined
      ? `${name} has a rating of ${rating} on KnightVerse.`
      : `View ${name}'s profile and ratings on KnightVerse.`;
  const title = `${name} | KnightVerse`;

  return {
    title,
    description,
    openGraph: { title, description, type: "profile", username: name },
    twitter: { card: "summary", title, description },
  };
}

export default function PlayerLayout({ children }: Props) {
  return children;
}
