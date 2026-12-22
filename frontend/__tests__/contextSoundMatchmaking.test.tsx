import React from "react";
import { act, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { SoundProvider, useSound } from "@/context/SoundContext";
import {
  MatchmakingProvider,
  useMatchmakingContext,
} from "@/context/matchmakingContext";

class MockAudio {
  preload = "";
  muted = false;
  volume = 1;
  currentTime = 0;
  src = "";
  cloneNode() { return new MockAudio(); }
  load() {}
  play() { return Promise.resolve(); }
}

function SoundProbe() {
  const { volume, setVolume, isMuted, setIsMuted, soundPack, setSoundPack } = useSound();
  return (
    <div>
      <span data-testid="sound">{`${volume}|${isMuted}|${soundPack}`}</span>
      <button onClick={() => setVolume(80)}>vol</button>
      <button onClick={() => setIsMuted(true)}>mute</button>
      <button onClick={() => setSoundPack("arcade")}>pack</button>
    </div>
  );
}

function MatchmakingProbe() {
  const { aiPersonality, setAiPersonality, chessVariant, setChessVariant } =
    useMatchmakingContext();
  return (
    <div>
      <span data-testid="mm">{`${aiPersonality}|${chessVariant}`}</span>
      <button onClick={() => setAiPersonality("defensive")}>ai</button>
      <button onClick={() => setChessVariant("blitz")}>variant</button>
    </div>
  );
}

function OutsideProbe({ useHook }: { useHook: () => unknown }) {
  try { useHook(); return <span>no-error</span>; }
  catch (error) { return <span>{(error as Error).message}</span>; }
}

describe("SoundContext and matchmakingContext (#1861)", () => {
  beforeEach(() => {
    localStorage.clear();
    vi.stubGlobal("Audio", MockAudio);
  });
  afterEach(() => {
    vi.unstubAllGlobals();
    localStorage.clear();
  });

  it("SoundProvider exposes defaults, updates state and guards outside use", () => {
    render(<SoundProvider><SoundProbe /></SoundProvider>);
    expect(screen.getByTestId("sound").textContent).toBe("50|false|standard");
    act(() => { screen.getByText("vol").click(); screen.getByText("mute").click(); screen.getByText("pack").click(); });
    expect(screen.getByTestId("sound").textContent).toBe("80|true|arcade");

    const outside = render(<OutsideProbe useHook={useSound} />);
    expect(outside.container.textContent).toContain("useSound must be used within a SoundProvider");
  });

  it("MatchmakingProvider exposes defaults, updates state and guards outside use", () => {
    render(<MatchmakingProvider><MatchmakingProbe /></MatchmakingProvider>);
    expect(screen.getByTestId("mm").textContent).toBe("aggressive|standard");
    act(() => { screen.getByText("ai").click(); screen.getByText("variant").click(); });
    expect(screen.getByTestId("mm").textContent).toBe("defensive|blitz");

    const outside = render(<OutsideProbe useHook={useMatchmakingContext} />);
    expect(outside.container.textContent).toContain("useMatchmakingContext must be used within MatchmakingProvider");
  });
});
