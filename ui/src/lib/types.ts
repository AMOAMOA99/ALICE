// Контракты Command Center. Источник истины — docs/architecture/UI_CONTRACTS.md.
// Все поля в camelCase; отсутствие данных — null, а не выдуманное значение.

export type Status =
  | "ready"
  | "degraded"
  | "initializing"
  | "paused"
  | "unavailable"
  | "failed";

export type AiMode = "local" | "remote" | "unavailable";

export interface CoreStatus {
  status: Status;
  degraded: boolean;
  diagnostics: string | null;
  message: string | null;
}

export interface AiStatus {
  status: Status;
  provider: string | null;
  model: string | null;
  mode: AiMode;
  note: string | null;
}

export interface VoiceStatus {
  tts: Status;
  asr: Status;
  speaker: string | null;
  /** Озвучивать ответы (общая настройка ui-state.txt). */
  autoSpeak: boolean;
  note: string | null;
  /** Реально выбранный движок: qwen3-tts, silero или winrt. */
  engine: string;
  model: string | null;
  profile: string | null;
  /** auto, ru или en. */
  language: string | null;
  /** Seed VoiceDesign; null — случайный выбор. */
  seed: number | null;
  /** Пик VRAM последнего синтеза, МБ. */
  vramMb: number | null;
  /** Время синтеза последнего ответа, мс. */
  latencyMs: number | null;
  /** Real-time factor последнего синтеза. */
  rtf: number | null;
  /** Последний ответ взят из кэша. */
  cached: boolean;
  fallback: string | null;
}

/** Настройки TTS из общего ui-state.txt. */
export interface VoiceSettings {
  profile: string;
  instruct: string;
  instructRu: string | null;
  instructEn: string | null;
  /** Seed VoiceDesign; null — случайный выбор. */
  seed: number | null;
  language: "auto" | "ru" | "en";
  engine: "auto" | "qwen" | "silero";
  speed: number;
  pitch: number;
  volume: number;
  autoSpeak: boolean;
  voice: string | null;
  qwenAvailable: boolean;
  model: string | null;
}

export interface MemoryDomain {
  domain: string;
  count: number;
  disabled: boolean;
}

export interface MemoryEntry {
  id: number;
  category: string;
  key: string;
  value: string;
  source: string;
  createdAtMs: number;
  updatedAtMs: number;
  disabled: boolean;
}

export interface MemoryImportReport {
  mode: "merge" | "replace";
  settings: number;
  entries: number;
  notes: number;
  corrections: number;
  rules: number;
  taskHistory: number;
  stats: number;
  beforeBytes: number | null;
  afterBytes: number | null;
  backupPath: string;
}

export interface MemoryPruneReport {
  cutoffMs: number;
  taskHistory: number;
  toolResults: number;
  statistics: number;
  entryHistory: number;
  beforeBytes: number | null;
  afterBytes: number | null;
  backupPath: string;
}

export interface MemoryStatus {
  status: Status;
  domains: number | null;
  entries: number | null;
  sizeBytes: number | null;
  breakdown: MemoryDomain[];
  note: string | null;
}

export interface VisionStatus {
  status: Status;
  uia: boolean;
  ocr: boolean;
  note: string | null;
}

export interface NetworkStatus {
  status: Status;
  note: string | null;
}

export interface IntegrationStatus {
  id: string;
  name: string;
  status: Status;
  note: string;
}

export interface LearningStatus {
  status: Status;
  note: string;
}

export interface SystemState {
  schemaVersion: number;
  version: string;
  profile: string;
  uptimeSecs: number;
  core: CoreStatus;
  ai: AiStatus;
  voice: VoiceStatus;
  memory: MemoryStatus;
  planner: Status;
  vision: VisionStatus;
  pcControl: Status;
  network: NetworkStatus;
  integrations: IntegrationStatus[];
  learning: LearningStatus;
  capturedAt: number;
}

export interface NowPlaying {
  title: string;
  artist: string;
  app: string;
}

export interface Telemetry {
  cpuRatio: number;
  cpuCores: number;
  ramUsedGib: number;
  ramTotalGib: number;
  diskUsedGib: number;
  diskTotalGib: number;
  gpu: string | null;
  vramUsedGib: number | null;
  vramGib: number | null;
  gpuRatio: number;
  processes: number;
  windows: number;
  apps: number;
  memoryDomains: number;
  memoryEntries: number;
  nowPlaying: NowPlaying | null;
  capturedAt: number;
}

export type EventLevel = "info" | "warn" | "error";

export interface AppEvent {
  id: number;
  kind: string;
  source: string;
  message: string;
  level: EventLevel;
  timestampMs: number;
}

export interface TaskInfo {
  id: string;
  title: string;
  state: string;
  priority: string;
  progress: number | null;
  startedAt: number | null;
}

export interface TasksSnapshot {
  items: TaskInfo[];
  note: string | null;
}

export interface CommandResult {
  ok: boolean;
  text: string;
  actions: string[];
  error: string | null;
  durationMs: number;
}

export interface SpeechAudio {
  /** Настоящий WAV в base64 — его проигрывает и анализирует Web Audio. */
  wavBase64: string;
  engine: string;
  truncated: boolean;
  durationMs: number | null;
}
