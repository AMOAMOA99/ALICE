// Контракты Command Center. Источник истины — docs/architecture/UI_CONTRACTS.md.
// Все поля в camelCase; отсутствие данных — null, а не выдуманное значение.

// --- Evolution Engine (addendum §17) ---

export type EvolutionDimensionName =
  | "progress"
  | "competence"
  | "reliability"
  | "transfer"
  | "planning"
  | "resilience"
  | "recovery"
  | "efficiency"
  | "memory"
  | "autonomy";

export interface EvolutionDimension {
  dimension: EvolutionDimensionName;
  value: number | null;
  trials: number;
}

// `attempted` — навык пробовали, но он ни разу не получился. Отдельно от
// `novice`: тот означает единичные успехи, а здесь успехов нет вовсе.
export type EvolutionMastery =
  | "unseen"
  | "attempted"
  | "novice"
  | "practiced"
  | "proficient";

export interface EvolutionSkill {
  id: string;
  mastery: EvolutionMastery;
  successfulTrials: number;
  totalTrials: number;
  missingDependencies: string[];
}

export interface EvolutionQuest {
  id: string;
  goal: string;
  status: string;
  missingSkills: string[];
}

export interface EvolutionSnapshot {
  overall: number;
  /** Версия методики, по которой посчитаны оценки. */
  xpModel: number;
  /** С какой версии пересчитали при загрузке; `null` — не пересчитывали. */
  migratedFrom: number | null;
  dimensions: EvolutionDimension[];
  skills: EvolutionSkill[];
  quests: EvolutionQuest[];
  acquiredSkills: number;
  economy: EvolutionEconomy;
}

export interface EvolutionEconomy {
  xp: number;
  researchPoints: number;
  developmentPoints: number;
  level: number;
  xpToNext: number;
  observations: number;
}

export type Status =
  | "ready"
  | "available"
  | "degraded"
  | "initializing"
  | "paused"
  | "unavailable"
  | "failed";

export type AiMode = "local" | "remote" | "unavailable";

/** Состояние лизы VRAM: та же тройка, что у `ixi_resources::ComponentState`. */
export type LeaseState = "cold" | "warming" | "loaded";

/** Текущая нужда держателя VRAM, а не сорт компонента. */
export type LeasePriority = "background" | "voice" | "interactive";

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
  /** Состояние лизы VRAM языковой модели. */
  vramState: LeaseState;
  /** Сколько VRAM записано за моделью, МиБ. */
  vramMb: number | null;
}

/** Держатель VRAM в журнале. */
export interface VramLease {
  /** Имя компонента: `llm:<id>` или `tts:qwen3`. */
  owner: string;
  priority: LeasePriority;
  state: LeaseState;
  /** Сколько VRAM записано, МиБ. */
  mib: number;
}

/** Журнал VRAM: ёмкость карты, чужие процессы и лизи IXI. */
export interface VramStatus {
  capacityMib: number;
  externalMib: number;
  reservedMib: number;
  availableMib: number;
  holders: VramLease[];
}

export interface VoiceStatus {
  tts: Status;
  asr: Status;
  speaker: string | null;
  /** Озвучивать ответы (общая настройка ui-state.txt). */
  autoSpeak: boolean;
  note: string | null;
  /** Реально выбранный движок (теперь всегда qwen3-tts). */
  engine: string;
  model: string | null;
  /** auto, ru или en. */
  language: string | null;
  /** Пик VRAM последнего синтеза, МБ. */
  vramMb: number | null;
  /** Время синтеза последнего ответа, мс. */
  latencyMs: number | null;
  /** Real-time factor последнего синтеза. */
  rtf: number | null;
  /** Последний ответ взят из кэша. */
  cached: boolean;
}

/** Настройки TTS из общего ui-state.txt. */
export interface VoiceSettings {
  language: "auto" | "ru" | "en";
  volume: number;
  autoSpeak: boolean;
  qwenAvailable: boolean;
  model: string | null;
  /** Путь к записи-референсу клонирования. */
  cloneReference: string;
  /** Транскрипт референса (ICL). */
  cloneText: string;
  /** Только x-vector: тембр без манеры речи. */
  cloneXVector: boolean;
  /** Файл референса существует? */
  cloneReferencePresent: boolean;
  /** Профиль ресурсов: eco/balanced/performance/adaptive. */
  resourceProfile: string;
  /** Результат последнего гейта ресурсов для TTS. */
  lastResourceGate: string | null;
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

/** Группа кандидатов-дубликатов (отчёт, не удаление). */
export interface MemoryDedupGroup {
  domain: string;
  value: string;
  duplicates: number[];
}

/** Отчёт о дубликатах памяти: только показ, автоматического удаления нет. */
export interface MemoryDedupReport {
  entryGroups: MemoryDedupGroup[];
  noteGroups: MemoryDedupGroup[];
  totalDuplicates: number;
}

/** Решение по разрешению из журнала ToolBridge. */
export interface PermissionDecision {
  action: string;
  risk: string;
  decision: string;
  reason: string | null;
  source: string;
  /**
   * Происхождение инструкции: `trusted` (просьба пользователя),
   * `untrusted` (данные извне: экран, страница, файл) или
   * `user_confirmed` (человек подтвердил действие лично).
   */
  provenance: "trusted" | "untrusted" | "user_confirmed";
  atMs: number;
}

/**
 * Запрос подтверждения, ожидающий ответа пользователя.
 *
 * Показывается в интерфейсе как вопрос: «разрешить это действие?».
 * `provenance` объясняет, откуда действие взялось — человеку важно знать,
 * что он подтверждает текст со страницы, а не свою собственную просьбу.
 */
export interface PendingConfirmation {
  id: number;
  action: string;
  risk: string;
  provenance: "trusted" | "untrusted" | "user_confirmed";
  description: string;
  reason: string;
  atMs: number;
}

/** Сводка журнала срабатываний защитного контура. */
export interface GuardMetrics {
  total: number;
  confirmed: number;
  falsePositive: number;
  pending: number;
  falsePositiveRate: number;
}

/** Источник данных автономного обучения (реестр, не контент). */
export interface LearningSource {
  id: number;
  uri: string;
  kind: string;
  title: string;
  license: string;
  trust: "fact" | "hypothesis" | "inference";
  checksum: string;
  status: string;
  addedAtMs: number;
  lastIndexedAtMs: number | null;
  chunks: number;
}

/** Результат ручной индексации источника. */
export interface SourceIndexReport {
  source: LearningSource;
  chunks: number;
  characters: number;
}

/** Событие из Sentinel-истории. */
export interface SentinelEvent {
  id: number;
  kind: string;
  timestampMs: number;
  source: string;
  taskId: string | null;
  payload: string | null;
}

/** Навык Learning Core (публикуется только после тестов). */
export interface LearningSkill {
  id: string;
  purpose: string;
  steps: string[];
  permissions: string[];
  verification: string;
  version: number;
  status: "draft" | "tested" | "approved" | "disabled";
  publishable: boolean;
  hasHistory: boolean;
}

/** Эксперимент Learning Core. */
export interface LearningExperiment {
  id: string;
  hypothesis: string;
  metric: string;
  baseline: number;
  candidate: number;
  higherIsBetter: boolean;
  minGain: number;
  gain: number;
  decision: "pending" | "accepted" | "rejected";
}

/** Кандидат в обучение: метаданные записи без значения. */
export interface TrainingCandidate {
  id: number;
  category: string;
  key: string;
  source: string;
  trust: "fact" | "hypothesis" | "inference";
  sensitive: boolean;
  ready: boolean;
  reason: string | null;
}

/** Готовая строка датасета. */
export interface TrainingSample {
  category: string;
  key: string;
  value: string;
  source: string;
}

/** Запись памяти с оценкой векторной близости. */
export interface ScoredMemoryEntry {
  entry: MemoryEntry;
  score: number;
}

/** Состояние файла из манифеста целостности. */
export interface SentinelIntegrityEntry {
  path: string;
  state: "ok" | "changed" | "missing";
  actualHash: string;
}

/** Политика защитного контура Sentinel. */
export interface SentinelPolicy {
  detectors: number;
  policy: Array<{
    risk: "info" | "suspicious" | "high";
    level: number;
    action: string;
  }>;
}

/** Адаптивное правило с версиями. */
export interface LearningRule {
  name: string;
  versions: number;
  activeVersion: number | null;
  scope: string;
}

/** Итог оценки правила на исправлениях. */
export interface RuleEvaluationOutcome {
  rolledBack: boolean;
  activeVersion: number;
  worse: boolean;
  accuracy: number;
  correct: number;
  total: number;
  experiment: LearningExperiment;
}

/** Точка измерения производительности (реальная, измерено ядром). */
export interface MeasurePoint {
  kind: "startup" | "idle" | "voice" | "model" | "multi-task";
  at: number;
  processRam: number;
  availableRam: number;
}

/** Сводка измерений текущей сессии. */
export interface PerformanceMetrics {
  points: MeasurePoint[];
  peakProcessRam: number | null;
  averageAvailableRam: number | null;
  systemTotalRam: number | null;
}

/** Статус Microsoft Defender (только чтение). */
export interface DefenderStatus {
  available: boolean;
  antivirusEnabled?: boolean;
  realTimeProtectionEnabled?: boolean;
  serviceEnabled?: boolean;
  signatureAgeDays?: number;
  note?: string;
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
  /** Журнал VRAM: кто держит память и на каком этапе. */
  vram: VramStatus;
  capturedAt: number;
}

export interface NowPlaying {
  title: string;
  artist: string;
  app: string;
}

export interface MediaNowPlaying {
  title: string;
  artist: string;
  app: string;
  playing: boolean;
}

export interface WeatherState {
  status: "ready" | "unavailable";
  city: string | null;
  temperatureC: number | null;
  condition: string | null;
  note: string | null;
}

/** Проверка обновлений на GitHub. */
export interface UpdateCheck {
  /** `upToDate` — установлена свежая версия, `available` — есть новее. */
  status: "upToDate" | "available" | "unavailable" | "error";
  currentVersion: string;
  latestVersion: string | null;
  title: string | null;
  notes: string | null;
  publishedAt: string | null;
  assetName: string | null;
  assetSize: number | null;
  assetSha256: string | null;
  url: string | null;
  /**
   * Состояние подписи релиза: `verified` — подпись сошлась,
   * `unsigned` — манифеста нет, `invalid` — не принята,
   * `unconfigured`/`unavailable` — проверить не удалось,
   * `not_checked` — проверка не выполнялась.
   */
  signature: string;
  /** Пояснение к состоянию подписи. */
  signatureNote: string | null;
  /** Почему обновления недоступны — показывается пользователю. */
  note: string | null;
}

/** Результат скачивания обновления. */
export interface UpdateInstall {
  /** `verified` — файл скачан, подпись и SHA-256 манифеста совпали. */
  status: "downloaded" | "verified" | "error";
  version: string;
  artifactPath: string | null;
  sha256: string | null;
  /** Состояние подписи релиза на момент установки. */
  signature: string | null;
  /** Что осталось сделать оператору. */
  nextStep: string | null;
  note: string | null;
}

/** Фрагмент проиндексированного источника обучения. */
export interface LearningChunk {
  id: number;
  sourceId: number;
  ordinal: number;
  text: string;
  checksum: string;
  createdAtMs: number;
}

/** Запись накопленного опыта: устойчивый паттерн и число повторений. */
export interface ExperienceRecord {
  id: number;
  kind: string;
  key: string;
  summary: string;
  count: number;
  firstSeenMs: number;
  lastSeenMs: number;
}

/** Сводка по опыту. */
export interface ExperienceStats {
  totalObservations: number;
  totalPatterns: number;
  byKind: Array<{ kind: string; patterns: number; observations: number }>;
}

/** Ответ команды `learning_experience`. */
export interface ExperienceSummary {
  patterns: ExperienceRecord[];
  stats: ExperienceStats;
}

/** Узел графа знаний: инструмент, навык, приложение или тема. */
export interface KnowledgeEntity {
  id: string;
  kind: string;
  name: string;
  mentions: number;
  lastSeenMs: number;
}

/**
 * Связь графа знаний.
 *
 * `tier` — чем добыта: `exact` видно в данных, `normalized` — по алиасу,
 * `inferred` — догадка. Интерфейс показывает это, иначе догадка выглядела бы
 * как факт.
 */
export interface KnowledgeRelation {
  from: string;
  to: string;
  kind: string;
  weight: number;
  tier: string;
}

/** Ответ команды `knowledge_graph`. */
export interface KnowledgeGraphView {
  entities: KnowledgeEntity[];
  relations: KnowledgeRelation[];
}

/** Ответ команды `knowledge_path`: как связаны две сущности. */
export interface KnowledgePath {
  from: string;
  to: string;
  depth: number;
  found: boolean;
  path: string[];
  neighbours: Array<{ entity: string; kind: string }>;
}

/** Явный факт личного графа с объяснимой ссылкой на источник. */
export interface PersonalFact {
  id: number;
  subject: string;
  subjectKind: string;
  predicate: string;
  objectEntity: string | null;
  objectValue: string | null;
  sourceEntryId: number | null;
  sourceDomain: string;
  sourceKey: string;
  provenance: string;
  confidence: number;
  createdMs: number;
}

export interface PersonalFactQuery {
  facts: PersonalFact[];
  fallback: Array<{
    id: number;
    category: string;
    key: string;
    value: string;
    source: string;
    createdAtMs: number;
  }>;
  usedFallback: boolean;
}

export interface ConversationHit {
  id: number;
  kind: string;
  content: string;
  source: string;
  atMs: number;
  correlationId: string;
  rank: number;
}

export interface ClipboardItem {
  id: number;
  content: string;
  pinned: boolean;
  capturedMs: number;
  sourceApp: string;
}

export interface ClipboardSettings {
  enabled: boolean;
  retentionDays: number;
  maxItems: number;
}

export interface IndexedFile {
  path: string;
  name: string;
  extension: string;
  sizeBytes: number;
  modifiedMs: number;
}

export interface FileMovePreview {
  token: string;
  sourceRoot: string;
  targetRoot: string;
  files: string[];
  expiresMs: number;
}

export interface UserMacro {
  id: string;
  name: string;
  steps: Array<{ tool: string; args: Record<string, unknown> }>;
  enabled: boolean;
  version: number;
  createdMs: number;
  updatedMs: number;
}

export interface PromptEvalRun {
  id: string;
  datasetId: string;
  candidateA: string;
  candidateB: string;
  metrics: Record<string, unknown>;
  seed: number;
  createdMs: number;
}

export interface ScheduleDraft {
  id: string;
  name: string;
  specification: Record<string, unknown>;
  enabled: boolean;
  nextRunMs: number | null;
  lastRunMs: number | null;
  updatedMs: number;
}

export interface WikiPage {
  slug: string;
  title: string;
  body: string;
  source: string;
  createdMs: number;
  updatedMs: number;
  links: string[];
  backlinks: string[];
}

export interface IntegrationConfig {
  id: string;
  kind: string;
  endpoint: string;
  enabled: boolean;
  createdMs: number;
  updatedMs: number;
  connected: boolean;
  note: string;
}

export interface ProcessInfo {
  pid: number;
  name: string;
  executable: string | null;
  memoryBytes: number;
  parent: number | null;
}

export interface WindowInfo {
  id: number;
  title: string;
  processId: number | null;
  visible: boolean;
  active: boolean;
}

export interface UnitStatus {
  unit: string;
  active: boolean;
  state: string;
}

/**
 * Шаг цепочки журнала запросов.
 *
 * `kind` — шаг контура: запрос → план → решение → действие → проверка →
 * опыт → навык → отзыв. Детали (`payload`) приходят только при разборе одной
 * цепочки.
 */
export interface JournalStep {
  seq: number;
  kind: string;
  atMs: number;
  actor: string;
  subject: string;
  status: string;
  provenance: string;
  payload?: unknown;
}

/** Оценка ответа человеком: `up` — верно, `down` — нет. */
export type FeedbackVerdict = "up" | "down";

/** Сохранённый отзыв на цепочку запроса. */
export interface Feedback {
  chainId: string;
  verdict: FeedbackVerdict;
  comment: string;
  atMs: number;
}

/** Цепочка журнала: одна просьба и всё, что из неё вышло. */
export interface JournalChainView {
  id: string;
  steps: JournalStep[];
  verified: boolean;
  denied: boolean;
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

/** Страница, на которую ответ опирается. */
export interface Source {
  /** Адрес страницы. */
  url: string;
  /** Заголовок страницы (пустой, если страница его не отдала). */
  title: string;
}

export interface CommandResult {
  ok: boolean;
  text: string;
  actions: string[];
  /**
   * Цепочка журнала. Пустая строка — у неудачной просьбы цепочки нет:
   * runtime не отдаёт идентификатор вместе с ошибкой, а выдуманный привязал
   * бы отзыв к просьбе, которой не было.
   */
  chainId: string;
  /**
   * Страницы, на которые ответ опирается. Показываются отдельными
   * элементами нити, а не ищутся в тексте ответа.
   */
  sources: Source[];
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

/** Результат распознавания реплики пользователя (вход голосового диалога). */
export interface Transcription {
  /** Распознанный текст; пустая строка — речи не было. */
  text: string;
  /** Движок и модель, которые реально распознали. */
  engine: string;
  durationMs: number;
  audioMs: number;
}

/**
 * Вердикт компонента. Имена — те же, что у `ixi_fault::HealthVerdict::as_str`:
 * интерфейс не заводит свои, иначе одно и то же состояние называлось бы по-разному
 * в ядре и в панели.
 */
export type HealthVerdict = "ok" | "degraded" | "failed" | "missing";

/** Одна строка панели состояния. */
export interface ComponentHealth {
  id: string;
  name: string;
  verdict: HealthVerdict;
  /** Что именно видно: модель, число записей, текст ошибки. */
  detail: string;
  /** Что сделать руками; `null` — делать ничего не нужно. */
  fix: string | null;
  /** Действие, которое ядро выполнит по кнопке «исправить». */
  action: string | null;
}

/** Сводка по компонентам. */
export interface HealthState {
  /** Худший вердикт по всем компонентам. */
  verdict: HealthVerdict;
  /** Сколько компонентов в порядке. */
  ok: number;
  /** Сколько всего проверено. */
  total: number;
  components: ComponentHealth[];
}

/** Что ядро сделало по кнопке «исправить». */
export interface HealthFixResult {
  id: string;
  /** Что произошло — человеку, а не в журнал. */
  note: string;
}

/**
 * Шаг мастера первого запуска.
 *
 * `models` — не хватает движка или моделей; `voice` — не хватает записи
 * голоса; `done` — всё на месте.
 */
export type OnboardingStep = "models" | "voice" | "done";

/** Что видит машина: видеокарта, память, место на диске. */
export interface MachineView {
  /** Видеокарта определена? */
  gpu: boolean;
  /** Название видеокарты. */
  gpuName: string;
  /** VRAM, МиБ. `0` — неизвестно. */
  vramMib: number;
  /** Всего оперативной памяти, МиБ. */
  ramTotalMib: number;
  /** Свободно оперативной памяти, МиБ. */
  ramFreeMib: number;
  /** Свободно на диске с компонентами, МиБ. `0` — неизвестно. */
  diskFreeMib: number;
}

/** Один профиль в списке выбора. */
export interface ProfileOption {
  /** Имя профиля — его и отправляют ядру. */
  id: string;
  /** Короткое имя для человека. */
  title: string;
  /** Что профиль меняет. */
  summary: string;
  /** Модель, которую возьмёт профиль на этой машине. */
  model: string | null;
  /** Почему профиль этой машине не подходит. */
  note: string | null;
}

/** Профиль: текущий, рекомендованный и варианты на выбор. */
export interface ProfileState {
  /** Текущий профиль. */
  current: string;
  /** Рекомендованный машине. */
  recommended: string;
  /** Почему рекомендован именно он. */
  reason: string;
  /** Варианты на выбор. */
  options: ProfileOption[];
}

/** Одна модель в плане. */
export interface ModelState {
  /** Идентификатор модели в каталоге. */
  id: string;
  /** Имя для человека. */
  name: string;
  /** Файл модели на месте? */
  installed: boolean;
  /** Оценка размера, МиБ: файл плюс память при работе. */
  sizeMib: number;
  /** Имя для установщика. `null` — установщик эту модель не качает. */
  installer: string | null;
}

/** Модели: что есть и чего не хватает. */
export interface ModelsState {
  /** Движок (`llama-server`) на месте? */
  engine: boolean;
  /** Модель диалога. */
  dialogue: ModelState;
  /** Модель голосового хода. */
  voice: ModelState;
  /** Сколько надо скачать, МиБ. */
  needMib: number;
  /** Хватает ли места на диске. */
  diskEnough: boolean;
}

/** Референс голоса. */
export interface VoiceView {
  /** Куда ядро слушает референс. */
  reference: string;
  /** Файл на месте? */
  present: boolean;
}

/** Что видно про загрузку компонентов. */
export interface DownloadView {
  /** `running` — идёт, `stalled` — оборвалась, `done` и `failed` — итог. */
  state: "running" | "stalled" | "done" | "failed";
  /** Этап установщика: «Модель qwen3.5-9b», «Vosk (распознавание речи)». */
  stage: string;
  /** Имя скачиваемого файла. */
  file: string;
  /** Сколько уже скачано, байт. */
  downloaded: number;
  /** Сколько всего, байт. `0` — размер неизвестен. */
  total: number;
  /** Доля скачанного, проценты. `null` — размер неизвестен. */
  percent: number | null;
  /** Что сказал установщик: причина ошибки или итог. */
  message: string;
}

/**
 * Состояние мастера первого запуска.
 *
 * Поля — те же, что у `ixi_desktop_core::onboarding::OnboardingState`:
 * интерфейс не заводит свои.
 */
export interface OnboardingState {
  /** Текущий шаг мастера. */
  step: OnboardingStep;
  /** Всё на месте — мастер закончен. */
  done: boolean;
  /** Что видит машина. */
  machine: MachineView;
  /** Профиль. */
  profile: ProfileState;
  /** Модели. */
  models: ModelsState;
  /** Референс голоса. */
  voice: VoiceView;
  /** Идущая или недавняя загрузка. `null` — никто не качал. */
  download: DownloadView | null;
}

/** Что сделало действие мастера. */
export interface OnboardingResult {
  id: string;
  /** Что произошло — человеку, а не в журнал. */
  note: string;
}

/**
 * Ответ потокового распознавания на один кусок звука.
 *
 * `ready` — гипотеза созрела, ждать уточнений незачем. `earlyAnswer` —
 * готовый ответ без модели: он приходит только по устойчивой гипотезе и
 * только для правил, которые ничего не делают с машиной (часы, дата).
 */
export interface VoiceStreamState {
  /** Текущая частичная гипотеза. */
  partial: string;
  words: number;
  elapsedMs: number;
  ready: boolean;
  settled: boolean;
  earlyAnswer: string | null;
  /** Итоговый текст реплики. Только при `final`. */
  text: string | null;
  /** Итог совпал с гипотезой, по которой стартовали. */
  agreesWithReady: boolean;
}

/** Прочитанная страница при пополнении графа. */
export interface FeedPage {
  /** Адрес. */
  url: string;
  /** Заголовок (пустой, если страница его не отдала). */
  title: string;
  /** Сколько символов текста получено. */
  chars: number;
  /** Сколько связей добавило чтение. */
  relations: number;
  /** Почему страница не прочиталась (null — прочиталась). */
  error: string | null;
}

/** Итог пополнения графа знаний из сети. */
export interface FeedReport {
  /** Тема, по которой читали. */
  topic: string;
  /** Прочитанные страницы. */
  pages: FeedPage[];
  /** Адреса, пропущенные как уже прочитанные. */
  skipped: string[];
  /** Сколько сущностей затронуто. */
  entities: number;
  /** Сколько связей записано. */
  relations: number;
  /** Сколько тем выписала модель (0 — модели не было). */
  extracted: number;
  /** Человеческая строка об итоге. */
  note: string;
}

/** Состояние фонового чтения. */
export interface ReadingState {
  /** Включено ли. */
  enabled: boolean;
  /** Когда читали в последний раз, мс с эпохи. */
  lastMs: number | null;
  /** Через сколько будет следующая попытка, мс. */
  nextInMs: number | null;
  /** Чем закончилась прошлая попытка. */
  note: string;
}

/** Одна модель каталога в составе компонентов. */
export interface ComponentModel {
  /** Идентификатор из каталога. */
  id: string;
  /** Имя файла. */
  file: string;
  /** Есть ли файл. */
  present: boolean;
  /** Размер в МиБ. */
  sizeMib: number;
  /** Сигнатура GGUF совпала (null — проверить не удалось). */
  magicOk: boolean | null;
  /** Что не так (null — всё в порядке). */
  problem: string | null;
}

/** Лишний файл в каталоге моделей. */
export interface ComponentOrphan {
  /** Имя файла. */
  file: string;
  /** Размер в МиБ. */
  sizeMib: number;
}

/** Состав компонентов: что лежит на диске. */
export interface ComponentsReport {
  /** Движок найден. */
  server: boolean;
  /** Модели каталога. */
  models: ComponentModel[];
  /** Лишние файлы. */
  orphans: ComponentOrphan[];
  /** Сколько моделей на месте. */
  installed: number;
  /** Сколько файлов не похожи на модели. */
  broken: number;
  /** Сколько места занимают лишние файлы, МиБ. */
  orphanMib: number;
  /** Человеческая строка об итоге. */
  note: string;
}

/** Одна модель в проверке обновлений. */
export interface ModelUpdate {
  /** Идентификатор из манифеста. */
  id: string;
  /** Имя файла из манифеста. */
  file: string;
  /** Размер в манифесте, байт. */
  remoteBytes: number;
  /** Размер установленного файла, байт. */
  installedBytes: number | null;
  /** `current`, `missing`, `different`, `broken` или `unknown`. */
  status: string;
  /** Есть ли модель в каталоге этой сборки. */
  known: boolean;
  /** Нужно ли скачивать. */
  needsDownload: boolean;
}

/** Итог проверки обновлений моделей по манифесту релиза. */
export interface ModelUpdatesReport {
  /** Откуда читался манифест. */
  source: string;
  /** Тег релиза, если источник ответил. */
  release: string | null;
  /** `current`, `updates`, `unavailable` или `empty`. */
  status: string;
  /** Человеческая строка об итоге. */
  note: string;
  /** Модели релиза. */
  models: ModelUpdate[];
}

/** Ошибка запроса, которую IXI запомнила. */
export interface RequestError {
  /** Нормализованный ключ: по нему считается повторяемость. */
  key: string;
  /** Полный текст последнего наблюдения. */
  summary: string;
  /** Сколько раз встретилась. */
  count: number;
  /** Когда встретилась в последний раз, мс с эпохи. */
  lastMs: number;
}

/** Находка по запросу «как исправить». */
export interface HelpHit {
  /** Заголовок страницы. */
  title: string;
  /** Адрес. */
  url: string;
  /** Выдержка. */
  snippet: string;
}

/** Что нашлось по ошибке. */
export interface ErrorHelp {
  /** Запрос, который ушёл в поиск (уже без путей). */
  query: string;
  /** Находки. */
  hits: HelpHit[];
  /** Человеческая строка об итоге. */
  note: string;
}

/** Предложение исправления: действие из закрытого списка и причина. */
export interface FixProposal {
  /** Действие: retry_model, install_ai, components_report, background_off, none. */
  action: string;
  /** Почему именно оно — словами модели. */
  reason: string;
  /** Человеческая строка об итоге. */
  note: string;
}

/** Что сделало применённое исправление. */
export interface ApplyOutcome {
  /** Какое действие применили. */
  action: string;
  /** Что получилось. */
  note: string;
}

/** Что дало подтверждение улучшения. */
export interface ConfirmOutcome {
  /** Сколько очков начислено. */
  xp: number;
  /** Человеческая строка об итоге. */
  note: string;
}
