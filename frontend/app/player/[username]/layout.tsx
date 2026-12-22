import type { Metadata } from "next";
import { fetchPlayerProfile } from "@/lib/playerProfileService";

const FALLBACK_DESCRIPTION =
  "View a KnightVerse player profile, ratings and recent games.";

export async function generateMetadata({
  params,
}: {
  params: Promise<{ username: string }>;
}): Promise<Metadata> {
  const { username: raw } = await params;
  const username = decodeURIComponent(raw ?? "");
  const title = `${username || "Player"} | KnightVerse`;
  const fallback: Metadata = {
    title,
    description: FALLBACK_DESCRIPTION,
    openGraph: { title, description: FALLBACK_DESCRIPTION, type: "profile" },
    twitter: { card: "summary", title, description: FALLBACK_DESCRIPTION },
  };

  try {
    const profile = await fetchPlayerProfile(username);
    const rating = Object.values(profile.ratings)[0];
    const description = `KnightVerse player ${profile.username}${rating !== undefined ? ` — ${rating} rating` : ""}.`;
    return {
      title: `${profile.username} | KnightVerse`,
      description,
      openGraph: { title: `${profile.username} | KnightVerse`, description, type: "profile" },
      twitter: { card: "summary", title: profile.username, description },
    };
  } catch {
    return fallback;
  }
}

export default function PlayerLayout({ children }: { children: React.ReactNode }) {
  return children;
}
