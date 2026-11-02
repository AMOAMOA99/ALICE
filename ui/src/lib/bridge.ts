import type {
  AppEvent,
  CommandResult,
  EvolutionSnapshot,
  MediaNowPlaying,
  MemoryEntry,
  MemoryImportReport,
  MemoryPruneReport,
  MemoryDedupReport,
  PermissionDecision,
  PendingConfirmation,
  GuardMetrics,
  LearningSource,
  SourceIndexReport,
  LearningChunk,
  ExperienceSummary,
  ExperienceStats,
  SpeechAudio,
  Transcription,
  VoiceStreamState,
  SystemState,
  TasksSnapshot,
  Telemetry,
  VoiceSettings,
  SentinelEvent,
  LearningSkill,
  Feedback,
  FeedbackVerdict,
  HealthFixResult,
  HealthState,
  OnboardingResult,
  OnboardingState,
  FeedReport,
  ReadingState,
  ComponentsReport,
  ModelUpdatesReport,
  RequestError,
  ErrorHelp,
  FixProposal,
  ApplyOutcome,
  ConfirmOutcome,
  JournalChainView,
  KnowledgeGraphView,
  KnowledgePath,
  PersonalFactQuery,
  ConversationHit,
  ClipboardItem,
  ClipboardSettings,
  ProcessInfo,
  WindowInfo,
  UnitStatus,
  LearningExperiment,
  TrainingCandidate,
  TrainingSample,
  ScoredMemoryEntry,
  SentinelIntegrityEntry,
  SentinelPolicy,
  LearningRule,
  RuleEvaluationOutcome,
  PerformanceMetrics,
  DefenderStatus,
  WeatherState,
  UpdateCheck,
  UpdateInstall,
} from "./types";

// Одна оболочка после гейта X (ADR-0023/0021): Electron — window.ixi из
// preload. В обычном браузере (vite dev) window.ixi нет: интерфейс должен
// честно показать, что ядро недоступно, а не подставлять демонстрационные
// данные.
export const isElectron = (): boolean =>
  typeof window !== "undefined" && window.ixi?.shell === "electron";

// «Ядро доступно» для страниц.
export const hasCore = (): boolean => isElectron();

export class BridgeError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "BridgeError";
  }
}

function reason(error: unknown): string {
  return typeof error === "string"
    ? error
    : error instanceof Error
      ? error.message
      : "Неизвестная ошибка IPC";
}

async function call<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  if (!isElectron()) {
    throw new BridgeError(
      "Оболочка Electron не запущена: ядро IXI недоступно",
    );
  }
  try {
    return await window.ixi!.invoke<T>(command, args);
  } catch (error) {
    throw new BridgeError(reason(error));
  }
}

export const bridge = {
  systemState: (): Promise<SystemState> => call<SystemState>("system_state"),
  telemetry: (): Promise<Telemetry | null> => call<Telemetry | null>("telemetry"),
  events: (limit = 80): Promise<AppEvent[]> => call<AppEvent[]>("events", { limit }),
  tasks: (): Promise<TasksSnapshot> => call<TasksSnapshot>("tasks"),
  sendCommand: (text: string, voice = false): Promise<CommandResult> =>
    call<CommandResult>("send_command", { text, voice }),
  synthesizeSpeech: (text: string, voice?: string): Promise<SpeechAudio> =>
    call<SpeechAudio>("synthesize_speech", voice ? { text, voice } : { text }),
  transcribeAudio: (pcm: string): Promise<Transcription> =>
    call<Transcription>("transcribe_audio", { pcm }),
  /**
   * Подать кусок звука в потоковое распознавание.
   *
   * `reset` открывает реплику заново, `final` её закрывает и возвращает
   * итоговый текст. Ответ приходит на каждый кусок — канал опроса, а не
   * события: интерфейсу нужен ответ именно на отправленный кусок.
   */
  voiceStream: (
    pcm: string,
    options: { final?: boolean; reset?: boolean } = {},
  ): Promise<VoiceStreamState> =>
    call<VoiceStreamState>("voice_stream", {
      pcm,
      final: options.final ?? false,
      reset: options.reset ?? false,
    }),
  stopSpeech: (): Promise<void> => call<void>("stop_speech"),
  /** Подогреть нейроголос в фоне перед первым ответом (true — загрузка запущена). */
  warmVoice: (): Promise<boolean> => call<boolean>("warm_voice"),
  voiceSettings: (): Promise<VoiceSettings> =>
    call<VoiceSettings>("voice_settings"),
  setVoiceSetting: (key: string, value: string): Promise<VoiceSettings> =>
    call<VoiceSettings>("set_voice_setting", { key, value }),
  sentinelHistory: (limit = 50): Promise<SentinelEvent[]> =>
    call<SentinelEvent[]>("sentinel_history", { limit }),
  sentinelIntegrity: (): Promise<SentinelIntegrityEntry[]> =>
    call<SentinelIntegrityEntry[]>("sentinel_integrity"),
  sentinelPolicy: (): Promise<SentinelPolicy> =>
    call<SentinelPolicy>("sentinel_policy"),
  evolutionSnapshot: (): Promise<EvolutionSnapshot> =>
    call<EvolutionSnapshot>("evolution_snapshot"),
  learningSkills: (): Promise<LearningSkill[]> =>
    call<LearningSkill[]>("learning_skills"),
  learningExperiments: (): Promise<LearningExperiment[]> =>
    call<LearningExperiment[]>("learning_experiments"),
  learningCandidates: (): Promise<TrainingCandidate[]> =>
    call<TrainingCandidate[]>("learning_candidates"),
  learningDataset: (limit = 500): Promise<TrainingSample[]> =>
    call<TrainingSample[]>("learning_dataset", { limit }),
  learningSkillTransition: (
    id: string,
    action: "test" | "approve" | "disable",
  ): Promise<LearningSkill> =>
    call<LearningSkill>("learning_skill_transition", { id, action }),
  learningSkillRollback: (id: string): Promise<LearningSkill> =>
    call<LearningSkill>("learning_skill_rollback", { id }),
  learningRules: (): Promise<LearningRule[]> =>
    call<LearningRule[]>("learning_rules"),
  learningEvaluateRule: (name: string): Promise<RuleEvaluationOutcome> =>
    call<RuleEvaluationOutcome>("learning_evaluate_rule", { name }),
  performanceMetrics: (): Promise<PerformanceMetrics> =>
    call<PerformanceMetrics>("performance_metrics"),
  sentinelDefender: (): Promise<DefenderStatus> =>
    call<DefenderStatus>("sentinel_defender"),
  learningRecordExperiment: (input: {
    hypothesis: string;
    metric: string;
    baseline: number;
    candidate: number;
    higherIsBetter?: boolean;
    minGain?: number;
  }): Promise<LearningExperiment> =>
    call<LearningExperiment>("learning_record_experiment", input),
  memoryEntries: (options: {
    query?: string;
    category?: string;
    includeDisabled?: boolean;
    limit?: number;
  } = {}): Promise<MemoryEntry[]> =>
    call<MemoryEntry[]>("memory_entries", options),
  memorySimilar: (query: string, limit = 50): Promise<ScoredMemoryEntry[]> =>
    call<ScoredMemoryEntry[]>("memory_similar", { query, limit }),
  memoryRemember: (
    category: string,
    key: string,
    value: string,
  ): Promise<MemoryEntry> =>
    call<MemoryEntry>("memory_remember", { category, key, value }),
  memoryForget: (id: number): Promise<boolean> =>
    call<boolean>("memory_forget", { id }),
  memoryEntryUpdate: (id: number, value: string): Promise<MemoryEntry> =>
    call("memory_entry_update", { id, value }),
  memorySetEntryDisabled: (id: number, disabled: boolean): Promise<boolean> =>
    call<boolean>("memory_set_entry_disabled", { id, disabled }),
  memorySetDomain: (domain: string, enabled: boolean): Promise<boolean> =>
    call<boolean>("memory_set_domain", { domain, enabled }),
  memoryImportJson: (
    json: string,
    replace: boolean,
    confirmReplace: boolean,
  ): Promise<MemoryImportReport> =>
    call<MemoryImportReport>("memory_import_json", {
      json,
      replace,
      confirmReplace,
    }),
  memoryPrune: (days: number): Promise<MemoryPruneReport> =>
    call<MemoryPruneReport>("memory_prune", { days }),
  memoryDuplicates: (): Promise<MemoryDedupReport> =>
    call<MemoryDedupReport>("memory_duplicates"),
  permissionHistory: (): Promise<PermissionDecision[]> =>
    call<PermissionDecision[]>("permission_history"),
  permissionClear: (): Promise<void> => call<void>("permission_clear"),
  permissionPending: (): Promise<PendingConfirmation[]> =>
    call<PendingConfirmation[]>("permission_pending"),
  permissionAnswer: (id: number, allow: boolean): Promise<void> =>
    call<void>("permission_answer", { id, allow }),
  guardMetrics: (): Promise<GuardMetrics> =>
    call<GuardMetrics>("guard_metrics"),
  guardClassify: (
    verdict: "false_positive" | "confirmed",
  ): Promise<void> => call<void>("guard_classify", { verdict }),
  learningSources: (): Promise<LearningSource[]> =>
    call<LearningSource[]>("learning_sources"),
  learningSourceAdd: (input: {
    uri: string;
    kind: string;
    title?: string;
    license?: string;
    trust?: "fact" | "hypothesis" | "inference";
  }): Promise<LearningSource> => call<LearningSource>("learning_source_add", input),
  learningSourceRemove: (id: number): Promise<boolean> =>
    call<boolean>("learning_source_remove", { id }),
  learningSourceSetStatus: (
    id: number,
    status: string,
  ): Promise<LearningSource> => call<LearningSource>("learning_source_set_status", { id, status }),
  learningIndexSource: (id: number, maxBytes?: number): Promise<SourceIndexReport> =>
    call<SourceIndexReport>("learning_index_source", { id, maxBytes }),
  learningSearch: (query: string, limit?: number): Promise<LearningChunk[]> =>
    call<LearningChunk[]>("learning_search", { query, limit }),
  learningExperience: (limit?: number): Promise<ExperienceSummary> =>
    call<ExperienceSummary>("learning_experience", limit ? { limit } : {}),
  learningIdleMaintenance: (): Promise<{
    writtenPatterns: number;
    derivedSkills: number;
    skills: string[];
    stats: ExperienceStats;
  }> => call("learning_idle_maintenance"),
  knowledgeGraph: (limit?: number): Promise<KnowledgeGraphView> =>
    call<KnowledgeGraphView>("knowledge_graph", limit ? { limit } : {}),
  knowledgePath: (from: string, to: string, depth?: number): Promise<KnowledgePath> =>
    call<KnowledgePath>("knowledge_path", depth ? { from, to, depth } : { from, to }),
  memoryGraphQuery: (
    subject: string,
    predicate?: string,
    depth?: number,
  ): Promise<PersonalFactQuery> =>
    call<PersonalFactQuery>("memory_graph_query", { subject, predicate, depth }),
  memoryGraphRemember: (
    subject: string,
    predicate: string,
    object: string,
    objectIsEntity = false,
  ): Promise<{ relationId: number; source: { entryId: number; domain: string; key: string }; provenance: string }> =>
    call("memory_graph_remember", { subject, predicate, object, objectIsEntity }),
  memoryGraphForget: (relationId: number): Promise<boolean> =>
    call<boolean>("memory_graph_forget", { relationId }),
  memoryGraphAlias: (canonicalName: string, alias: string, kind = "other"): Promise<boolean> =>
    call<boolean>("memory_graph_alias", { canonicalName, alias, kind }),
  memoryGraphCoverage: (): Promise<{ webSources: number; sourcesWithoutEntities: number; emptyRatio: number; tier2Recommended: boolean; note: string }> =>
    call("memory_graph_coverage"),
  memoryGraphReindex: (): Promise<{ indexed: number; skipped: number; note: string }> =>
    call("memory_graph_reindex"),
  memoryHistorySearch: (
    query: string,
    options?: { sinceMs?: number; untilMs?: number; limit?: number },
  ): Promise<ConversationHit[]> =>
    call("memory_history_search", { query, ...options }),
  memoryHistoryForget: (id: number): Promise<boolean> =>
    call<boolean>("memory_history_forget", { id }),
  memoryHistorySettings: (enabled: boolean): Promise<{ enabled: boolean; count: number }> =>
    call("memory_history_settings", { enabled }),
  memoryHistoryStatus: (): Promise<{ enabled: boolean; count: number; retentionDays: number }> => call("memory_history_status"),
  memoryHistoryClear: (): Promise<number> => call<number>("memory_history_clear"),
  memoryHistoryRetention: (days: number): Promise<number> => call<number>("memory_history_retention", { days }),
  memoryWikiSearch: (query: string, limit = 30): Promise<import("./types").WikiPage[]> =>
    call("memory_wiki_search", { query, limit }),
  memoryWikiPage: (slug: string): Promise<import("./types").WikiPage | null> =>
    call("memory_wiki_page", { slug }),
  memoryWikiSave: (title: string, body: string, source = "user-explicit"): Promise<import("./types").WikiPage> =>
    call("memory_wiki_save", { title, body, source }),
  memoryWikiDelete: (slug: string): Promise<boolean> => call("memory_wiki_delete", { slug }),
  clipboardHistoryStatus: (): Promise<ClipboardSettings> => call("clipboard_history_status"),
  clipboardHistorySettings: (
    enabled: boolean,
    retentionDays?: number,
    maxItems?: number,
  ): Promise<ClipboardSettings> =>
    call("clipboard_history_settings", { enabled, retentionDays, maxItems }),
  clipboardHistoryCapture: (): Promise<number | null> => call("clipboard_history_capture"),
  clipboardHistorySearch: (query: string, limit?: number): Promise<ClipboardItem[]> =>
    call("clipboard_history_search", { query, limit }),
  clipboardHistoryPin: (id: number, pinned: boolean): Promise<boolean> =>
    call("clipboard_history_pin", { id, pinned }),
  clipboardHistoryForget: (id: number): Promise<boolean> =>
    call("clipboard_history_forget", { id }),
  clipboardHistoryExclude: (executable: string, excluded: boolean): Promise<string[]> =>
    call("clipboard_history_exclude", { executable, excluded }),
  clipboardHistoryExclusions: (): Promise<string[]> => call("clipboard_history_exclusions"),
  clipboardHistoryAutoCapture: (enabled: boolean, pollMs?: number): Promise<{ enabled: boolean; pollMs: number; previouslyEnabled: boolean }> =>
    call("clipboard_history_auto_capture", { enabled, pollMs }),
  clipboardHistoryAutoStatus: (): Promise<{ enabled: boolean; pollMs: number; note: string }> =>
    call("clipboard_history_auto_status"),
  filesystemRoots: (): Promise<Array<{ path: string; enabled: boolean }>> => call("filesystem_roots"),
  filesystemRootSet: (path: string, enabled: boolean): Promise<string[]> => call("filesystem_root_set", { path, enabled }),
  filesystemIndex: (root: string, maxFiles?: number): Promise<{ root: string; indexed: number; skipped: number; truncated: boolean }> =>
    call("filesystem_index", { root, maxFiles }),
  filesystemSearch: (query: string, options: { extension?: string; modifiedAfterMs?: number; limit?: number } = {}): Promise<import("./types").IndexedFile[]> =>
    call("filesystem_search", { query, ...options }),
  filesystemMovePreview: (paths: string[], target: string): Promise<import("./types").FileMovePreview> =>
    call("filesystem_move_preview", { paths: JSON.stringify(paths), target }),
  filesystemMoveCommit: (token: string, confirm: boolean): Promise<{ token: string; moved: Array<{ from: string; to: string }> }> =>
    call("filesystem_move_commit", { token, confirm }),
  fileRecover: (token: string): Promise<{ token: string; recovered: number }> => call("file_recover", { token }),
  windowLayouts: (): Promise<Array<{ name: string; windows: unknown[] }>> => call("window_layouts"),
  windowLayoutSave: (name: string): Promise<number> => call("window_layout_save", { name }),
  windowLayoutApply: (name: string): Promise<{ name: string; focused: number; missing: string[]; note: string }> => call("window_layout_apply", { name }),
  powerScheduleList: (): Promise<Array<{ id: number; action: string; atMs: number }>> => call("power_schedule_list"),
  powerScheduleAdd: (action: "sleep" | "hibernate", atMs: number): Promise<number> => call("power_schedule_add", { action, atMs }),
  powerScheduleRemove: (id: number): Promise<boolean> => call("power_schedule_remove", { id }),
  systemTemperature: (): Promise<{ available: boolean; sensors: Array<{ sensor: string; celsius: number; source: string }>; note: string }> => call("system_temperature"),
  macroSave: (name: string, steps: Array<{ tool: string; args: Record<string, unknown> }>): Promise<import("./types").UserMacro> =>
    call("macro_save", { name, stepsJson: JSON.stringify(steps) }),
  macroList: (): Promise<import("./types").UserMacro[]> => call("macro_list"),
  macroSetEnabled: (id: string, enabled: boolean): Promise<boolean> => call("macro_set_enabled", { id, enabled }),
  macroPreview: (id: string): Promise<{ macro: import("./types").UserMacro; executable: boolean; note: string }> => call("macro_preview", { id }),
  macroRun: (id: string, confirm: boolean): Promise<unknown> => call("macro_run", { id, confirm }),
  macroDelete: (id: string): Promise<boolean> => call("macro_delete", { id }),
  promptEvalRuns: (limit = 50): Promise<import("./types").PromptEvalRun[]> => call("prompt_eval_runs", { limit }),
  promptEvalSave: (datasetId: string, candidateA: string, candidateB: string, metrics: Record<string, unknown>, seed: number): Promise<string> =>
    call("prompt_eval_save", { datasetId, candidateA, candidateB, metricsJson: JSON.stringify(metrics), seed }),
  scheduleDraft: (name: string, specification: Record<string, unknown>): Promise<number> =>
    call("evolution_schedule", { name, specification: JSON.stringify(specification) }),
  scheduleDrafts: (): Promise<import("./types").ScheduleDraft[]> => call("evolution_schedule_list"),
  scheduleSetEnabled: (id: string, enabled: boolean): Promise<boolean> => call("evolution_schedule_set", { id, enabled }),
  scheduleDelete: (id: string): Promise<boolean> => call("evolution_schedule_delete", { id }),
  integrations: (): Promise<import("./types").IntegrationConfig[]> => call("integration_list"),
  integrationConfigure: (kind: "imap" | "caldav" | "mqtt", endpoint: string, enabled = false): Promise<string> =>
    call("integration_configure", { kind, endpoint, enabled }),
  integrationTest: (id: string): Promise<unknown> => call("integration_test", { id }),
  integrationRemove: (id: string): Promise<boolean> => call("integration_remove", { id }),
  mailDraft: (messageId: string, body: string): Promise<string> => call("mail_draft", { messageId, body }),
  mailDrafts: (): Promise<Array<{ id: string; messageId: string; body: string; createdMs: number; editedMs: number }>> => call("mail_draft_list"),
  calendarEvents: (fromMs: number, toMs: number): Promise<unknown[]> => call("calendar_events", { fromMs, toMs }),
  mailSearch: (query: string): Promise<unknown[]> => call("mail_search", { query }),
  mediaLibraryAdd: (uri: string, title: string, kind: "audio" | "video"): Promise<string> => call("media_library_add", { uri, title, kind }),
  mediaQueueAdd: (itemId: string): Promise<number> => call("media_queue_add", { itemId }),
  mediaQueueRemove: (position: number): Promise<boolean> => call("media_queue_remove", { position }),
  mediaQueuePlayNext: (): Promise<{ position: number; id: string; title: string; uri: string; kind: string; pid: number; note: string }> => call("media_queue_play_next"),
  mediaQueue: (): Promise<Array<{ position: number; id: string; title: string; uri: string; kind: string }>> => call("media_queue_list"),
  systemProcesses: (query?: string): Promise<ProcessInfo[]> => call("system_processes", query ? { query } : {}),
  systemWindows: (): Promise<WindowInfo[]> => call("system_windows"),
  systemServices: (): Promise<UnitStatus[]> => call("system_services"),
  systemProcessTerminate: (pid: number, force = false, confirm = false): Promise<void> =>
    call("system_process_terminate", { pid, force, confirm }),
  clipboardHistoryClear: (): Promise<number> => call("clipboard_history_clear"),
  journalRecent: (limit?: number): Promise<JournalChainView[]> =>
    call<JournalChainView[]>("journal_recent", limit ? { limit } : {}),
  journalChain: (id: string): Promise<JournalChainView> =>
    call<JournalChainView>("journal_chain", { id }),
  feedbackRecord: (
    chainId: string,
    verdict: FeedbackVerdict,
    comment?: string,
  ): Promise<Feedback> =>
    call<Feedback>(
      "feedback_record",
      comment ? { chainId, verdict, comment } : { chainId, verdict },
    ),
  feedbackRecent: (limit?: number): Promise<Feedback[]> =>
    call<Feedback[]>("feedback_recent", limit ? { limit } : {}),
  memoryExportJson: (): Promise<string> => call<string>("memory_export_json"),
  mediaNowPlaying: (): Promise<MediaNowPlaying | null> =>
    call<MediaNowPlaying | null>("media_now_playing"),
  /** Состояние компонентов: что работает, что отвалилось, чего не хватает. */
  health: (): Promise<HealthState> => call<HealthState>("health"),
  /** Выполнить действие строки панели состояния (докачать, повторить запуск). */
  healthFix: (id: string): Promise<HealthFixResult> =>
    call<HealthFixResult>("health_fix", { id }),
  /** Мастер первого запуска: видеокарта, профиль, модели, референс голоса. */
  onboarding: (): Promise<OnboardingState> => call<OnboardingState>("onboarding"),
  /** Сменить профиль ресурсов: Eco, Balanced или Performance. */
  onboardingProfile: (name: string): Promise<OnboardingResult> =>
    call<OnboardingResult>("onboarding_profile", { name }),
  /** Скачать модели одним нажатием: установщик докачивает с места обрыва. */
  onboardingModels: (model: string): Promise<OnboardingResult> =>
    call<OnboardingResult>("onboarding_models", { model }),
  /** Пополнить граф знаний по теме: поиск, чтение страниц, связи с источником. */
  knowledgeFeed: (topic: string, pages?: number): Promise<FeedReport> =>
    call<FeedReport>("knowledge_feed", pages ? { topic, pages } : { topic }),
  /** Ошибки запросов, которые запомнились: повторяемость и последний текст. */
  errorsRecent: (limit?: number): Promise<RequestError[]> =>
    call<RequestError[]>("errors_recent", limit ? { limit } : {}),
  /** Поиск решения по ошибке; без аргумента — по последней. */
  errorHelp: (error?: string): Promise<ErrorHelp> =>
    call<ErrorHelp>("error_help", error ? { error } : {}),
  /** Предложение исправления: модель выбирает одно действие из списка. */
  errorFix: (error?: string): Promise<FixProposal> =>
    call<FixProposal>("error_fix", error ? { error } : {}),
  /** Применить предложенное исправление: только действие из закрытого списка. */
  errorApply: (action: string, error?: string): Promise<ApplyOutcome> =>
    call<ApplyOutcome>("error_apply", error ? { action, error } : { action }),
  /** Подтвердить, что исправление помогло: очки за подтверждённое улучшение. */
  errorConfirm: (error?: string): Promise<ConfirmOutcome> =>
    call<ConfirmOutcome>("error_confirm", error ? { error } : {}),
  /** Состав компонентов: движок, модели, битые файлы и лишние GGUF. */
  componentsReport: (): Promise<ComponentsReport> => call<ComponentsReport>("components_report"),
  /** Проверить по манифесту релиза, какие модели новее или отсутствуют. */
  modelsUpdate: (): Promise<ModelUpdatesReport> => call<ModelUpdatesReport>("models_update"),
  /** Фоновое чтение: без аргумента — состояние, с аргументом — включить или выключить. */
  backgroundReading: (enabled?: boolean): Promise<ReadingState> =>
    call<ReadingState>("background_reading", enabled === undefined ? {} : { enabled }),
  weather: (): Promise<WeatherState> => call<WeatherState>("weather"),
  /** Проверить наличие новой версии на GitHub. */
  updateCheck: (): Promise<UpdateCheck> => call<UpdateCheck>("update_check"),
  /** Скачать и проверить артефакт обновления. */
  updateInstall: (version?: string): Promise<UpdateInstall> =>
    call<UpdateInstall>("update_install", version ? { version } : {}),
};
