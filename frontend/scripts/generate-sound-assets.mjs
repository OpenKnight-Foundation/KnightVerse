/**
 * Generates the board sound packs served from `frontend/public/sounds`.
 *
 * Each pack provides three short cues — move, capture and check — as small
 * 16-bit mono WAV files so `SoundContext` can pre-load them with
 * HTMLAudioElement and play them instantly when a move lands (#1351 / FE-110).
 *
 * Run from `frontend/`:  node scripts/generate-sound-assets.mjs
 */
import { mkdir, writeFile } from "node:fs/promises";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const outRoot = resolve(here, "../public/sounds");

const SAMPLE_RATE = 22050;
const PACKS = ["standard", "arcade", "minimalist"];
const EVENTS = ["move", "capture", "check"];

/** Pack-specific synthesizers. Each returns the final sample [-1, 1]. */
const SYNTHS = {
  standard: {
    // Wooden chess-set taps: damped sine knocks with a pitch drop.
    move: (t) => knock(t, 0.07, 950, 580),
    capture: (t) => knock(t, 0.13, 620, 330) + 0.6 * knock(t - 0.055, 0.06, 480, 320),
    check: (t) => knock(t, 0.1, 1350, 900) + 0.25 * ring(t - 0.02, 0.12, 1760),
  },
  arcade: {
    // Chiptune blips: square waves with fast envelopes and pitch sweeps.
    move: (t) => beep(t, 0.08, 660, 660) * env(t, 0.08),
    capture: (t) => beep(t, 0.16, 880, 392) * env(t, 0.16),
    check: (t) => beep(t, 0.22, 523, 1046) * env(t, 0.22),
  },
  minimalist: {
    // Quiet, very short sine ticks that stay out of the way.
    move: (t) => tick(t, 0.045, 1000),
    capture: (t) => tick(t, 0.05, 740) + 0.5 * tick(t - 0.06, 0.045, 620),
    check: (t) => tick(t, 0.07, 1500),
  },
};

function env(t, dur) {
  if (t < 0 || t >= dur) return 0;
  const attack = Math.min(1, t / 0.005);
  return attack * Math.exp(-t / (dur * 0.45));
}

function sine(freq) {
  return Math.sin(2 * Math.PI * freq);
}

/** Wooden knock: damped oscillation gliding from `f0` down to `f1`. */
function knock(t, dur, f0, f1) {
  if (t < 0 || t >= dur) return 0;
  const k = t / dur;
  const f = f0 + (f1 - f0) * k;
  return 0.85 * sine(f * t) * Math.exp(-t / (dur * 0.28)) + 0.05 * noise(t);
}

/** Sustained partial that fades slowly (adds a metallic edge to checks). */
function ring(t, dur, freq) {
  if (t < 0 || t >= dur) return 0;
  return sine(freq * t) * Math.exp(-t / (dur * 0.6));
}

/** Square-ish arcade tone sweeping linearly from `f0` to `f1`. */
function beep(t, dur, f0, f1) {
  if (t < 0 || t >= dur) return 0;
  const k = t / dur;
  const f = f0 + (f1 - f0) * k;
  const phase = 2 * Math.PI * (f0 * t + ((f1 - f0) * t * k) / 2);
  const duty = 0.5 + 0.15 * Math.sin(2 * Math.PI * 6 * t); // subtle PWM shimmer
  const raw = (t / (1 / f)) % 1 < duty ? 1 : -1;
  return 0.55 * raw;
}

/** Soft sine tick with an exponential decay. */
function tick(t, dur, freq) {
  if (t < 0 || t >= dur) return 0;
  return 0.6 * sine(freq * t) * Math.exp(-t / (dur * 0.3));
}

let noiseSeed = 42;
function noise(t) {
  // Transient "thock" texture, cheap deterministic PRNG keeps builds reproducible.
  if (t < 0 || t > 0.004) return 0;
  noiseSeed = (noiseSeed * 1103515245 + 12345) % 2147483648;
  return ((noiseSeed / 1073741824) - 1) * 0.4;
}

function render(synth, duration) {
  const frames = Math.round(duration * SAMPLE_RATE);
  const samples = new Int16Array(frames);
  for (let i = 0; i < frames; i++) {
    const t = i / SAMPLE_RATE;
    const value = Math.max(-1, Math.min(1, synth(t)));
    samples[i] = Math.round(value * 0x7fff);
  }
  return samples;
}

function wavBuffer(samples) {
  const dataBytes = samples.length * 2;
  const buffer = Buffer.alloc(44 + dataBytes);
  buffer.write("RIFF", 0, "ascii");
  buffer.writeUInt32LE(36 + dataBytes, 4);
  buffer.write("WAVE", 8, "ascii");
  buffer.write("fmt ", 12, "ascii");
  buffer.writeUInt32LE(16, 16); // PCM chunk size
  buffer.writeUInt16LE(1, 20); // PCM format
  buffer.writeUInt16LE(1, 22); // mono
  buffer.writeUInt32LE(SAMPLE_RATE, 24);
  buffer.writeUInt32LE(SAMPLE_RATE * 2, 28); // byte rate
  buffer.writeUInt16LE(2, 32); // block align
  buffer.writeUInt16LE(16, 34); // bits per sample
  buffer.write("data", 36, "ascii");
  buffer.writeUInt32LE(dataBytes, 40);
  for (let i = 0; i < samples.length; i++) {
    buffer.writeInt16LE(samples[i], 44 + i * 2);
  }
  return buffer;
}

const DURATIONS = {
  move: 0.09,
  capture: 0.16,
  check: 0.24,
};

let written = 0;
for (const pack of PACKS) {
  for (const event of EVENTS) {
    const dir = resolve(outRoot, pack);
    await mkdir(dir, { recursive: true });
    const samples = render(SYNTHS[pack][event], DURATIONS[event]);
    await writeFile(resolve(dir, `${event}.wav`), wavBuffer(samples));
    written += 1;
  }
}
console.log(`Wrote ${written} sound assets under frontend/public/sounds.`);
