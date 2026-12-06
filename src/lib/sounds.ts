/**
 * Sounds the app plays when something needs the user. They are synthesised with the Web Audio API,
 * so there are no sound files to ship. Each preset is a short run of tones.
 */

/** What a preset sounds like. `none` plays nothing. */
export type SoundPreset = "none" | "chime" | "bell" | "pop" | "pulse";

/** The moments that make a sound: a delegated task finished, the user is asked to approve, the orchestrator is done. */
export type SoundEvent = "task" | "attention" | "done";

export type SoundChoices = Record<SoundEvent, SoundPreset>;

export const SOUND_PRESETS: Array<{ id: SoundPreset; label: string }> = [
  { id: "none", label: "Off" },
  { id: "chime", label: "Chime" },
  { id: "bell", label: "Bell" },
  { id: "pop", label: "Pop" },
  { id: "pulse", label: "Pulse" },
];

export const SOUND_EVENTS: Array<{ id: SoundEvent; label: string }> = [
  { id: "task", label: "A delegated task finishes" },
  { id: "attention", label: "Approval is needed" },
  { id: "done", label: "The CEO is done" },
];

export const DEFAULT_SOUNDS: SoundChoices = { task: "pop", attention: "chime", done: "bell" };

type Tone = { freq: number; start: number; dur: number; wave: OscillatorType; gain: number };

const TONES: Record<Exclude<SoundPreset, "none">, Tone[]> = {
  chime: [
    { freq: 880, start: 0, dur: 0.5, wave: "sine", gain: 0.25 },
    { freq: 1320, start: 0.12, dur: 0.6, wave: "sine", gain: 0.18 },
  ],
  bell: [
    { freq: 660, start: 0, dur: 1.2, wave: "triangle", gain: 0.3 },
    { freq: 990, start: 0, dur: 0.8, wave: "sine", gain: 0.12 },
  ],
  pop: [
    { freq: 520, start: 0, dur: 0.12, wave: "square", gain: 0.1 },
    { freq: 780, start: 0.07, dur: 0.1, wave: "square", gain: 0.08 },
  ],
  pulse: [
    { freq: 440, start: 0, dur: 0.14, wave: "sine", gain: 0.25 },
    { freq: 440, start: 0.22, dur: 0.14, wave: "sine", gain: 0.25 },
    { freq: 440, start: 0.44, dur: 0.14, wave: "sine", gain: 0.25 },
  ],
};

let context: AudioContext | null = null;

function audioContext(): AudioContext | null {
  if (context) return context;
  const Constructor =
    window.AudioContext ?? (window as unknown as { webkitAudioContext?: typeof AudioContext }).webkitAudioContext;
  if (!Constructor) return null;
  context = new Constructor();
  return context;
}

/** Plays one preset now. A machine without audio, or a refused context, makes this a no-op. */
export function playSound(preset: SoundPreset): void {
  if (preset === "none" || typeof window === "undefined") return;
  try {
    const ctx = audioContext();
    if (!ctx) return;
    void ctx.resume().catch(() => undefined);
    const origin = ctx.currentTime;
    for (const tone of TONES[preset]) {
      const oscillator = ctx.createOscillator();
      const gain = ctx.createGain();
      const from = origin + tone.start;
      oscillator.type = tone.wave;
      oscillator.frequency.value = tone.freq;
      gain.gain.setValueAtTime(0.0001, from);
      gain.gain.exponentialRampToValueAtTime(tone.gain, from + 0.01);
      gain.gain.exponentialRampToValueAtTime(0.0001, from + tone.dur);
      oscillator.connect(gain).connect(ctx.destination);
      oscillator.start(from);
      oscillator.stop(from + tone.dur + 0.02);
    }
  } catch {
    // Audio is an extra: a failure here must never disturb the run.
  }
}

/** Plays the sound chosen for this moment in the given choices. */
export function announce(event: SoundEvent, choices: SoundChoices): void {
  playSound(choices[event]);
}
