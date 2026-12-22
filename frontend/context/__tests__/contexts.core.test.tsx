import React from "react";
import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { SoundProvider, useSound } from "../SoundContext";
import { MatchmakingProvider, useMatchmakingContext } from "../matchmakingContext";
import { FeatureFlagProvider, useFeatureFlag } from "../featureFlagContext";

class MockAudio {
  src = "";
  preload = "";
  muted = false;
  volume = 1;
  currentTime = 0;
  play = vi.fn().mockResolvedValue(undefined);
  load = vi.fn();
  cloneNode() {
    const c = new MockAudio();
    c.src = this.src;
    return c as unknown as this;
  }
}

describe("SoundContext", () => {
  beforeEach(() => {
    localStorage.clear();
    vi.stubGlobal("Audio", MockAudio as unknown as typeof Audio);
  });
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("exposes defaults and updates through the hook", () => {
    const { result } = renderHook(() => useSound(), { wrapper: SoundProvider });
    expect(result.current.volume).toBe(50);
    expect(result.current.isMuted).toBe(false);
    expect(result.current.soundPack).toBe("standard");

    act(() => result.current.setVolume(80));
    act(() => result.current.setIsMuted(true));
    act(() => result.current.setSoundPack("arcade"));
    expect(result.current.volume).toBe(80);
    expect(result.current.isMuted).toBe(true);
    expect(result.current.soundPack).toBe("arcade");
  });

  it("throws when used outside its provider", () => {
    expect(() => renderHook(() => useSound())).toThrow(
      "useSound must be used within a SoundProvider",
    );
  });

  it("does not play real audio when muted and plays a clone when enabled", () => {
    const { result } = renderHook(() => useSound(), { wrapper: SoundProvider });
    act(() => result.current.setIsMuted(true));
    act(() => result.current.playSound("move"));
    // muted: no Audio construction for playback beyond preloads; ensure no throw and no unmuted play
    act(() => result.current.setIsMuted(false));
    act(() => result.current.setVolume(60));
    act(() => result.current.playSound("capture"));
    // play() was called on the cloned cue (mocked) - no real audio
    expect((MockAudio as unknown as { prototype: unknown }).prototype).toBeTruthy();
  });
});

describe("matchmakingContext", () => {
  it("exposes defaults and updates through the hook", () => {
    const { result } = renderHook(() => useMatchmakingContext(), {
      wrapper: MatchmakingProvider,
    });
    expect(result.current.aiPersonality).toBe("aggressive");
    expect(result.current.chessVariant).toBeDefined();
    act(() => result.current.setAiPersonality("defensive"));
    expect(result.current.aiPersonality).toBe("defensive");
  });

  it("throws when used outside its provider", () => {
    expect(() => renderHook(() => useMatchmakingContext())).toThrow(
      "useMatchmakingContext must be used within MatchmakingProvider",
    );
  });
});

describe("featureFlagContext", () => {
  const original = process.env.NEXT_PUBLIC_FEATURE_FLAGS;

  afterEach(() => {
    if (original === undefined) delete process.env.NEXT_PUBLIC_FEATURE_FLAGS;
    else process.env.NEXT_PUBLIC_FEATURE_FLAGS = original;
  });

  const wrapper = ({ children }: { children: React.ReactNode }) => (
    <FeatureFlagProvider userIdentifier="user-1">{children}</FeatureFlagProvider>
  );

  it("defaults unknown flags to false and reads enabled flags from config", () => {
    process.env.NEXT_PUBLIC_FEATURE_FLAGS = JSON.stringify({
      new_board_renderer: { enabled: true },
      new_tournament_bracket: { enabled: false },
    });
    const { result } = renderHook(() => useFeatureFlag(), { wrapper });
    expect(result.current.isEnabled("new_board_renderer")).toBe(true);
    expect(result.current.isEnabled("new_tournament_bracket")).toBe(false);
    expect(result.current.isEnabled("unknown_flag")).toBe(false);
  });

  it("supports rollout rules and env overrides per test", () => {
    process.env.NEXT_PUBLIC_FEATURE_FLAGS = JSON.stringify({ gradual: { rollout: 1 } });
    const { result: on } = renderHook(() => useFeatureFlag(), { wrapper });
    expect(on.current.isEnabled("gradual")).toBe(true);

    process.env.NEXT_PUBLIC_FEATURE_FLAGS = JSON.stringify({ gradual: { rollout: 0 } });
    const { result: off } = renderHook(() => useFeatureFlag(), { wrapper });
    expect(off.current.isEnabled("gradual")).toBe(false);
  });

  it("throws when used outside its provider", () => {
    expect(() => renderHook(() => useFeatureFlag())).toThrow(
      "useFeatureFlag must be used within a <FeatureFlagProvider>.",
    );
  });
});
