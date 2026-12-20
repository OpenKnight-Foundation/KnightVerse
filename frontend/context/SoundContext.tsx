"use client";

import React, {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useRef,
  useState,
} from "react";

export type SoundPack = "standard" | "arcade" | "minimalist";
export type SoundEvent = "move" | "capture" | "check";

const SOUND_EVENTS: SoundEvent[] = ["move", "capture", "check"];
const SOUND_PACKS: SoundPack[] = ["standard", "arcade", "minimalist"];

const STORAGE_KEYS = {
  volume: "knightverse-sound-volume",
  muted: "knightverse-sound-muted",
  pack: "knightverse-sound-pack",
} as const;

interface SoundContextType {
  volume: number;
  setVolume: (v: number) => void;
  isMuted: boolean;
  setIsMuted: (m: boolean) => void;
  soundPack: SoundPack;
  setSoundPack: (s: SoundPack) => void;
  playSound: (event: SoundEvent) => void;
}

const SoundContext = createContext<SoundContextType | undefined>(undefined);

function isSoundPack(value: string | null): value is SoundPack {
  return value !== null && (SOUND_PACKS as string[]).includes(value);
}

function readStoredNumber(key: string, fallback: number): number {
  if (typeof window === "undefined") return fallback;
  try {
    const raw = window.localStorage.getItem(key);
    const parsed = raw === null ? NaN : Number(raw);
    return Number.isFinite(parsed) ? parsed : fallback;
  } catch {
    return fallback;
  }
}

function readStoredPack(): SoundPack {
  if (typeof window === "undefined") return "standard";
  try {
    const raw = window.localStorage.getItem(STORAGE_KEYS.pack);
    return isSoundPack(raw) ? raw : "standard";
  } catch {
    return "standard";
  }
}

/** Public URL of a pack's cue — served from `frontend/public/sounds`. */
export function soundAssetUrl(pack: SoundPack, event: SoundEvent): string {
  return `/sounds/${pack}/${event}.wav`;
}

export function SoundProvider({ children }: { children: React.ReactNode }) {
  const [volume, setVolume] = useState<number>(50);
  const [isMuted, setIsMuted] = useState<boolean>(false);
  const [soundPack, setSoundPack] = useState<SoundPack>("standard");

  /**
   * Restore persisted preferences after mount (not in the state initializers)
   * so the server-rendered and hydrated markup always match.
   */
  useEffect(() => {
    setVolume(Math.min(100, Math.max(0, readStoredNumber(STORAGE_KEYS.volume, 50))));
    setIsMuted(readStoredNumber(STORAGE_KEYS.muted, 0) === 1);
    setSoundPack(readStoredPack());
  }, []);

  useEffect(() => {
    if (typeof window === "undefined") return;
    try {
      window.localStorage.setItem(STORAGE_KEYS.volume, String(volume));
    } catch {
      // localStorage can be unavailable (private mode) — preference stays session-only.
    }
  }, [volume]);

  useEffect(() => {
    if (typeof window === "undefined") return;
    try {
      window.localStorage.setItem(STORAGE_KEYS.muted, isMuted ? "1" : "0");
    } catch {
      // Ignore storage errors.
    }
  }, [isMuted]);

  useEffect(() => {
    if (typeof window === "undefined") return;
    try {
      window.localStorage.setItem(STORAGE_KEYS.pack, soundPack);
    } catch {
      // Ignore storage errors.
    }
  }, [soundPack]);

  // Latest-value refs so the stable `playSound` callback never reads stale state.
  const volumeRef = useRef(volume);
  const mutedRef = useRef(isMuted);
  const packRef = useRef(soundPack);
  useEffect(() => {
    volumeRef.current = volume;
    mutedRef.current = isMuted;
    packRef.current = soundPack;
  }, [volume, isMuted, soundPack]);

  /** Pre-loaded cue per event for the active pack. */
  const audioElementsRef = useRef<Partial<Record<SoundEvent, HTMLAudioElement>>>({});

  // Pre-load the active pack's cues so the first move is heard without latency.
  useEffect(() => {
    if (typeof Audio === "undefined") return;

    const elements: Partial<Record<SoundEvent, HTMLAudioElement>> = {};
    for (const event of SOUND_EVENTS) {
      const audio = new Audio(soundAssetUrl(soundPack, event));
      audio.preload = "auto";
      audio.muted = true; // Keep the element silent; playback uses clones.
      elements[event] = audio;
    }
    audioElementsRef.current = elements;

    return () => {
      audioElementsRef.current = {};
      for (const audio of Object.values(elements)) {
        audio.src = "";
        audio.load();
      }
    };
  }, [soundPack]);

  const playSound = useCallback((event: SoundEvent) => {
    if (mutedRef.current) return;
    const level = Math.min(1, Math.max(0, volumeRef.current / 100));
    if (level === 0) return;

    const source = audioElementsRef.current[event];
    const url = soundAssetUrl(packRef.current, event);
    // Clone the pre-loaded element so rapid moves overlap instead of restarting.
    const cue: HTMLAudioElement = source ? (source.cloneNode(true) as HTMLAudioElement) : new Audio(url);
    cue.volume = level;
    cue.muted = false;
    cue.currentTime = 0;

    try {
      const playback = cue.play();
      // Autoplay policies or a still-buffering asset reject the promise — drop it.
      if (playback && typeof playback.catch === "function") {
        playback.catch(() => {});
      }
    } catch {
      // Older engines throw synchronously when playback cannot start.
    }
  }, []);

  return (
    <SoundContext.Provider
      value={{ volume, setVolume, isMuted, setIsMuted, soundPack, setSoundPack, playSound }}
    >
      {children}
    </SoundContext.Provider>
  );
}

export function useSound() {
  const context = useContext(SoundContext);
  if (context === undefined) {
    throw new Error('useSound must be used within a SoundProvider');
  }
  return context;
}
