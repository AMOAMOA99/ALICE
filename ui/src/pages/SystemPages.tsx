import {
  Brain,
  CalendarDays,
  Check,
  CircleDashed,
  Cpu,
  Database,
  Download,
  Eye,
  GraduationCap,
  ListChecks,
  Lock,
  Mail,
  Mic,
  MousePointer2,
  Network,
  NotebookPen,
  Play,
  Plug,
  Plus,
  RefreshCw,
  RotateCcw,
  Save,
  Search,
  Settings,
  ShieldCheck,
  Sparkles,
  Square,
  Trash2,
  Volume2,
  X,
} from "lucide-react";
import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type FormEvent,
} from "react";
import { bridge, hasCore } from "../lib/bridge";
import {
  clockTime,
  engineLabel,
  formatBytes,
  messageOf,
  statusLabel,
} from "../lib/format";
import type {
  SystemState,
  LeaseState,
  VoiceSettings,
  SentinelEvent,
  SentinelIntegrityEntry,
  SentinelPolicy,
  LearningRule,
  RuleEvaluationOutcome,
  PerformanceMetrics,
  DefenderStatus,
  LearningSkill,
  LearningExperiment,
  TrainingCandidate,
  PermissionDecision,
  GuardMetrics,
  LearningSource,
  EvolutionSnapshot,
  KnowledgeGraphView,
  KnowledgePath,
  PersonalFactQuery,
  ConversationHit,
  ClipboardItem,
  ClipboardSettings,
  UpdateCheck,
  UpdateInstall,
  LearningChunk,
  ExperienceSummary,
} from "../lib/types";
import { Panel, StatusPill } from "../components/Panel";
import { ComponentsPanel } from "../components/ComponentsPanel";
import { UnavailableCard } from "../components/UnavailableCard";
import type { UiPreferences } from "../lib/preferences";

const LANGUAGE_LABEL: Record<string, string> = {
  auto: "Авто (по тексту)",
  ru: "Русский",
  en: "English",
  Auto: "Авто",
  Russian: "Русский",
  English: "English",
};

interface VoiceDraft {
  language: "auto" | "ru" | "en";
  volume: number;
  autoSpeak: boolean;
  cloneReference: string;
  cloneText: string;
  cloneXVector: boolean;
}

function draftFrom(settings: VoiceSettings): VoiceDraft {
  return {
    language: settings.language,
    volume: settings.volume,
    autoSpeak: settings.autoSpeak,
    cloneReference: settings.cloneReference,
    cloneText: settings.cloneText,
    cloneXVector: settings.cloneXVector,
  };
}

function numberOr(value: string, fallback: number): number {
  const parsed = Number(value);
  return Number.isFinite(parsed) ? parsed : fallback;
}

export function VoicePage({ state }: { state: SystemState | null }) {
  const [settings, setSettings] = useState<VoiceSettings | null>(null);
  const [draft, setDraft] = useState<VoiceDraft | null>(null);
  const [testText, setTestText] = useState(
    "Привет. Меня зовут IXI Это проверка клонированного голоса: мягко, тепло и разборчиво.",
  );
  const [busy, setBusy] = useState(false);
  const [playing, setPlaying] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [lastEngine, setLastEngine] = useState<string | null>(null);
  const [lastDuration, setLastDuration] = useState<number | null>(null);
  const audioRef = useRef<HTMLAudioElement | null>(null);
  const audioUrlRef = useRef<string | null>(null);
  const requestRef = useRef(0);

  const stopAudio = useCallback(() => {
    const audio = audioRef.current;
    if (audio) {
      audio.onended = null;
      audio.pause();
      audio.removeAttribute("src");
      audio.load();
    }
    if (audioUrlRef.current) {
      URL.revokeObjectURL(audioUrlRef.current);
      audioUrlRef.current = null;
    }
    audioRef.current = null;
    setPlaying(false);
  }, []);

  const stopAll = useCallback(() => {
    // Invalidate the current synthesis request. Qwen is blocked inside CUDA,
    // so Rust kills its worker; the next request reloads the model.
    requestRef.current += 1;
    setBusy(false);
    stopAudio();
    if (hasCore()) {
      void bridge.stopSpeech().catch(() => {
        // Остановка — вспомогательное действие; ошибку синтеза покажет сам
        // запрос, если он ещё актуален.
      });
    }
  }, [stopAudio]);

  const load = useCallback(async () => {
    if (!hasCore()) {
      setError("Оболочка Electron не запущена: настройки голоса недоступны.");
      return;
    }
    try {
      const next = await bridge.voiceSettings();
      setSettings(next);
      setDraft(draftFrom(next));
      setError(null);
    } catch (cause) {
      setError(messageOf(cause));
    }
  }, []);

  useEffect(() => {
    void load();
    return () => stopAudio();
  }, [load, stopAudio]);

  const save = async () => {
    if (!draft || !settings) {
      return;
    }
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      const updates: Array<[string, string]> = [];
      if (draft.language !== settings.language) {
        updates.push(["voice_language", draft.language]);
      }
      if (draft.cloneReference !== settings.cloneReference) {
        updates.push(["voice_clone_reference", draft.cloneReference]);
      }
      if (draft.cloneText !== settings.cloneText) {
        updates.push(["voice_clone_text", draft.cloneText]);
      }
      if (draft.cloneXVector !== settings.cloneXVector) {
        updates.push(["voice_clone_x_vector", draft.cloneXVector ? "1" : "0"]);
      }
      if (draft.volume !== settings.volume) {
        updates.push(["volume", String(draft.volume)]);
      }
      if (draft.autoSpeak !== settings.autoSpeak) {
        updates.push(["voice", draft.autoSpeak ? "1" : "0"]);
      }
      for (const [key, value] of updates) {
        await bridge.setVoiceSetting(key, value);
      }
      const next = await bridge.voiceSettings();
      setSettings(next);
      setDraft(draftFrom(next));
      setNotice(
        updates.length
          ? `Сохранено настроек: ${updates.length}.`
          : "Изменений нет.",
      );
    } catch (cause) {
      setError(messageOf(cause));
    } finally {
      setBusy(false);
    }
  };

  const testVoice = async () => {
    const clean = testText.trim();
    if (!clean) {
      setError("Введите фразу для проверки голоса.");
      return;
    }
    const request = requestRef.current + 1;
    requestRef.current = request;
    setBusy(true);
    setError(null);
    setNotice(null);
    stopAudio();
    try {
      const speech = await bridge.synthesizeSpeech(clean);
      if (request !== requestRef.current) {
        return;
      }
      setLastEngine(speech.engine);
      setLastDuration(speech.durationMs ?? null);
      const binary = atob(speech.wavBase64);
      const bytes = new Uint8Array(binary.length);
      for (let index = 0; index < binary.length; index += 1) {
        bytes[index] = binary.charCodeAt(index);
      }
      const url = URL.createObjectURL(
        new Blob([bytes], { type: "audio/wav" }),
      );
      const audio = new Audio(url);
      audioUrlRef.current = url;
      audioRef.current = audio;
      audio.onended = () => {
        URL.revokeObjectURL(url);
        if (audioUrlRef.current === url) {
          audioUrlRef.current = null;
        }
        setPlaying(false);
      };
      audio.onerror = () => {
        stopAudio();
        setError("WebView не смог воспроизвести полученный WAV.");
      };
      await audio.play();
      if (request !== requestRef.current) {
        stopAudio();
        return;
      }
      setPlaying(true);
      setNotice(
        `Синтез выполнен через ${
          engineLabel(speech.engine)
        }${speech.truncated ? " (текст сокращён)" : ""}.`,
      );
    } catch (cause) {
      if (request !== requestRef.current) {
        return;
      }
      stopAudio();
      setError(messageOf(cause));
    } finally {
      if (request === requestRef.current) {
        setBusy(false);
      }
    }
  };

  const engine = state?.voice.engine ?? "unavailable";

  return (
    <div className="page-grid">
      <Panel
        title="Голос IXI"
        icon={<Volume2 size={16} />}
        aside={<StatusPill status={state?.voice.tts ?? "initializing"} compact />}
      >
        <ul className="facts">
          <li>
            <span>Система голоса</span>
            <strong>{engineLabel(engine)}</strong>
          </li>
          <li>
            <span>Модель</span>
            <strong>{state?.voice.model ?? "—"}</strong>
          </li>
          <li>
            <span>Голос</span>
            <strong>{state?.voice.speaker ?? "клон не настроен"}</strong>
          </li>
          <li>
            <span>Язык</span>
            <strong>
              {LANGUAGE_LABEL[state?.voice.language ?? ""] ??
                state?.voice.language ??
                "—"}
            </strong>
          </li>
          <li>
            <span>Пиковая видеопамять</span>
            <strong>
              {state?.voice.vramMb
                ? `${Math.round(state.voice.vramMb)} МБ`
                : "—"}
            </strong>
          </li>
          <li>
            <span>Задержка синтеза</span>
            <strong>
              {state?.voice.latencyMs
                ? `${Math.round(state.voice.latencyMs)} мс`
                : "—"}
            </strong>
          </li>
          <li>
            <span>RTF</span>
            <strong>
              {state?.voice.rtf ? state.voice.rtf.toFixed(2) : "—"}
            </strong>
          </li>
          <li>
            <span>Источник</span>
            <strong>
              {state?.voice.cached
                ? "кэш"
                : state?.voice.latencyMs
                  ? "модель"
                  : "—"}
            </strong>
          </li>
        </ul>
        <p className="note">
          {state?.voice.note ?? "Данные о голосе ещё не получены."}
        </p>
        <ul className="facts">
          <li>
            <span>Профиль ресурсов</span>
            <strong>{settings?.resourceProfile ?? "—"}</strong>
          </li>
          <li>
            <span>Гейт ресурсов (последний)</span>
            <strong title={settings?.lastResourceGate ?? undefined}>
              {settings?.lastResourceGate
                ? settings.lastResourceGate.length > 40
                  ? `${settings.lastResourceGate.slice(0, 40)}…`
                  : settings.lastResourceGate
                : "—"}
            </strong>
          </li>
        </ul>
      </Panel>

      <Panel
        title="Клонированный голос"
        icon={<Sparkles size={16} />}
        className="span-2"
        aside={<span className="tag mono">clone</span>}
      >
        {draft ? (
          <form
            className="voice-form"
            onSubmit={(event) => {
              event.preventDefault();
              void save();
            }}
          >
            <div className="voice-form__row">
              <label>
                Язык
                <select
                  value={draft.language}
                  onChange={(event) =>
                    setDraft({
                      ...draft,
                      language: event.target.value as VoiceDraft["language"],
                    })
                  }
                >
                  <option value="auto">Авто (по тексту)</option>
                  <option value="ru">Русский</option>
                  <option value="en">English</option>
                </select>
              </label>
              <label>
                Громкость
                <input
                  type="number"
                  min={0}
                  max={1}
                  step={0.05}
                  value={draft.volume}
                  onChange={(event) =>
                    setDraft({
                      ...draft,
                      volume: numberOr(event.target.value, draft.volume),
                    })
                  }
                />
              </label>
              <label className="voice-check">
                <input
                  type="checkbox"
                  checked={draft.autoSpeak}
                  onChange={(event) =>
                    setDraft({ ...draft, autoSpeak: event.target.checked })
                  }
                />
                Озвучивать ответы
              </label>
            </div>

            <div className="voice-clone">
              <label>
                Запись-референс (WAV/FLAC/MP3, 5–20 с чистой речи)
                <input
                  type="text"
                  value={draft.cloneReference}
                  placeholder="%LOCALAPPDATA%\IXI\runtime\qwen3tts\voice-clone\reference.wav"
                  onChange={(event) =>
                    setDraft({ ...draft, cloneReference: event.target.value })
                  }
                />
              </label>
              <label>
                Транскрипт референса (ICL)
                <textarea
                  rows={3}
                  value={draft.cloneText}
                  placeholder="Пусто — только тембр (x-vector), без манеры речи"
                  onChange={(event) =>
                    setDraft({ ...draft, cloneText: event.target.value })
                  }
                />
              </label>
              <label className="voice-check">
                <input
                  type="checkbox"
                  checked={draft.cloneXVector}
                  onChange={(event) =>
                    setDraft({ ...draft, cloneXVector: event.target.checked })
                  }
                />
                Только тембр (x-vector), без текста референса
              </label>
              <p className="note">
                IXI говорит только этим клонированным голосом; другого
                голоса и резервного движка нет. Клонируйте только голос, на
                который у вас есть права: свой голос, письменное согласие
                диктора или свободная лицензия.
                {settings?.cloneReferencePresent
                  ? " Референс найден."
                  : " Файл референса не найден: озвучка вернёт ошибку."}
                {settings?.qwenAvailable
                  ? ""
                  : " Qwen3-TTS Base не установлен: озвучка недоступна."}
              </p>
            </div>

            <p className="note">
              Qwen3-TTS Base возвращает полный WAV: потокового аудио нет,
              измеренный RTF 3.0–3.4. Клон повторяет высоту и манеру референса
              и не понижает голос. Любая правка референса или транскрипта
              меняет ключ кэша.
            </p>

            <div className="voice-actions">
              <button
                type="submit"
                className="button button--primary"
                disabled={busy}
              >
                <Save size={13} /> Сохранить
              </button>
              <button
                type="button"
                className="button"
                disabled={busy}
                onClick={() => void load()}
              >
                <RefreshCw size={13} /> Обновить
              </button>
              <span className="note">
                {settings?.qwenAvailable
                  ? `Qwen3-TTS установлен: ${settings.model ?? "модель найдена"}`
                  : "Qwen3-TTS Base не установлен: озвучки не будет"}
              </span>
            </div>
          </form>
        ) : (
          <p className="note">
            Настройки голоса не загружены. Проверьте, что Command Center запущен
            внутри оболочки Electron.
          </p>
        )}
      </Panel>

      <Panel
        title="Проверка голоса"
        icon={<Play size={16} />}
        className="span-2"
        aside={
          <span className="tag mono">
            {lastEngine ? engineLabel(lastEngine) : "нет прогона"}
          </span>
        }
      >
        <label className="voice-test">
          Тестовая фраза
          <textarea
            rows={3}
            value={testText}
            onChange={(event) => setTestText(event.target.value)}
          />
        </label>
        <div className="voice-actions">
          <button
            type="button"
            className="button button--primary"
            disabled={busy}
            onClick={() => void testVoice()}
          >
            <Play size={13} /> {busy ? "Синтез…" : "Синтезировать и прослушать"}
          </button>
          <button
            type="button"
            className="button"
            disabled={!busy && !playing}
            onClick={stopAll}
          >
            <Square size={13} /> Стоп
          </button>
          {lastDuration !== null ? (
            <span className="note">Длительность WAV: {lastDuration} мс.</span>
          ) : null}
        </div>
        {error ? (
          <div className="notice notice--error" role="alert">
            {error}
          </div>
        ) : null}
        {notice ? (
          <div className="notice notice--ok" role="status">
            {notice}
          </div>
        ) : null}
        <p className="note">
          Эта кнопка проверяет голос IXI и воспроизводит короткую запись.
          Если голос не готов, причина появится выше. Остановить воспроизведение
          можно в любой момент.
        </p>
      </Panel>

      <Panel
        title="Как IXI слышит вас"
        icon={<Mic size={16} />}
        aside={<StatusPill status={state?.voice.asr ?? "initializing"} compact />}
      >
        <ul className="facts">
          <li>
            <span>Микрофон</span>
            <strong>{statusLabel(state?.voice.asr ?? "initializing")}</strong>
          </li>
          <li>
            <span>Модель</span>
            <strong>Vosk + VAD</strong>
          </li>
        </ul>
        <p className="note">
          Микрофон включается в эквалайзере командного центра: уровень
          анализируется реальным Web Audio. Полный контур ASR/VAD остаётся в
          ixi-voice и требует отдельного подключения к оболочке.
        </p>
      </Panel>
    </div>
  );
}

export function VisionPage({ state }: { state: SystemState | null }) {
  return (
    <div className="page-grid">
      <Panel
        title="Что IXI видит на экране"
        icon={<Eye size={16} />}
        aside={<StatusPill status={state?.vision.status ?? "initializing"} compact />}
      >
        <ul className="facts">
          <li>
            <span>Управление окнами и кнопками</span>
            <strong>{state?.vision.uia ? "доступно" : "недоступно"}</strong>
          </li>
          <li>
            <span>Распознавание текста на экране</span>
            <strong>{state?.vision.ocr ? "доступно" : "недоступно"}</strong>
          </li>
          <li>
            <span>Захват экрана</span>
            <strong>{state?.vision.status === "ready" ? "доступен" : "недоступен"}</strong>
          </li>
        </ul>
        <p className="note">{state?.vision.note ?? "Возможности проверяются при первом запросе."}</p>
      </Panel>
      <Panel
        title="Действия на компьютере"
        icon={<MousePointer2 size={16} />}
        aside={<StatusPill status={state?.pcControl ?? "initializing"} compact />}
      >
        <p className="note">
          Клики, ввод и запуск приложений выполняются существующими инструментами
          ядра. Опасные действия требуют подтверждения через ToolBridge.
        </p>
        <p className="note">
          Состояние: <strong>{statusLabel(state?.pcControl ?? "initializing")}</strong>.
        </p>
      </Panel>
    </div>
  );
}

export function ModelsPage({ state }: { state: SystemState | null }) {
  const ai = state?.ai;
  const vram = state?.vram;
  const holders = vram?.holders ?? [];
  return (
    <div className="stack">
      <Panel
        title="Модель помощника"
        icon={<Cpu size={16} />}
        aside={<StatusPill status={ai?.status ?? "initializing"} compact />}
      >
        <ul className="facts">
          <li>
            <span>Поставщик модели</span>
            <strong>{ai?.provider ?? "неизвестен"}</strong>
          </li>
          <li>
            <span>Модель</span>
            <strong>{ai?.model ?? "запускается по запросу"}</strong>
          </li>
          <li>
            <span>Где работает</span>
            <strong>{ai?.mode === "local" ? "На этом компьютере" : ai?.mode === "remote" ? "Через интернет" : "Не работает"}</strong>
          </li>
          <li>
            <span>Состояние</span>
            <strong>{statusLabel(ai?.status ?? "initializing")}</strong>
          </li>
          <li>
            <span>Состояние</span>
            <strong>{vramStateLabel(ai?.vramState ?? "cold")}</strong>
          </li>
          <li>
            <span>Место в видеопамяти</span>
            <strong>{ai?.vramMb == null ? "—" : formatBytes(ai.vramMb * MIB)}</strong>
          </li>
        </ul>
        <p className="note">{ai?.note ?? "Данные о модели ещё не получены."}</p>
      </Panel>
      <Panel
        title="Память видеокарты"
        icon={<Database size={16} />}
        aside={<span className="tag">{holders.length}</span>}
      >
        {vram ? (
          <>
            <ul className="facts">
              <li>
                <span>Карта</span>
                <strong>{formatBytes(vram.capacityMib * MIB)}</strong>
              </li>
              <li>
                <span>Занято другими</span>
                <strong>{formatBytes(vram.externalMib * MIB)}</strong>
              </li>
              <li>
                <span>Занято компонентами IXI</span>
                <strong>{formatBytes(vram.reservedMib * MIB)}</strong>
              </li>
              <li>
                <span>Свободно</span>
                <strong>{formatBytes(vram.availableMib * MIB)}</strong>
              </li>
            </ul>
            {holders.length > 0 ? (
              <ul className="facts">
                {holders.map((lease) => (
                  <li key={lease.owner}>
                    <span>{leaseOwnerLabel(lease.owner)}</span>
                    <strong>
                      {vramStateLabel(lease.state)} · {formatBytes(lease.mib * MIB)}
                    </strong>
                  </li>
                ))}
              </ul>
            ) : (
              <p className="note">
                Сейчас видеопамять свободна: модели запускаются только когда
                они нужны.
              </p>
            )}
          </>
        ) : (
          <p className="note">Сведения о видеопамяти пока недоступны.</p>
        )}
      </Panel>
      <div className="info-grid">
        <div className="info">
          <span className="info__label">Запуск модели</span>
          <strong>По запросу</strong>
          <p>Модель запускается, когда вы задаёте вопрос, а не при открытии приложения.</p>
        </div>
        <div className="info">
          <span className="info__label">Загрузка моделей</span>
          <strong>Возможности модели</strong>
          <p>Здесь показаны выбранная модель и состояние файлов на компьютере.</p>
        </div>
        <div className="info">
          <span className="info__label">Защита ключей</span>
          <strong>Хранятся безопасно</strong>
          <p>Секретные ключи не передаются в интерфейс.</p>
        </div>
      </div>

      <ComponentsPanel />
    </div>
  );
}

export function IntegrationsPage({ state }: { state: SystemState | null }) {
  const items = state?.integrations ?? [];
  const [configured, setConfigured] = useState<import("../lib/types").IntegrationConfig[]>([]);
  const [kind, setKind] = useState<"imap" | "caldav" | "mqtt">("imap");
  const [endpoint, setEndpoint] = useState("");
  const [drafts, setDrafts] = useState<Array<{ id: string; messageId: string; body: string; createdMs: number; editedMs: number }>>([]);
  const [integrationError, setIntegrationError] = useState<string | null>(null);
  const [integrationNotice, setIntegrationNotice] = useState<string | null>(null);
  const refreshConfigured = useCallback(() => {
    if (!hasCore()) return;
    Promise.all([bridge.integrations(), bridge.mailDrafts()])
      .then(([next, nextDrafts]) => { setConfigured(next); setDrafts(nextDrafts); setIntegrationError(null); })
      .catch((cause) => setIntegrationError(messageOf(cause)));
  }, []);
  useEffect(() => { refreshConfigured(); }, [refreshConfigured]);
  const configure = async (event: FormEvent) => {
    event.preventDefault();
    try {
      await bridge.integrationConfigure(kind, endpoint, false);
      setEndpoint("");
      setIntegrationNotice("Endpoint сохранён выключенным. Сетевой клиент пока не подключён.");
      refreshConfigured();
    } catch (cause) { setIntegrationError(messageOf(cause)); }
  };
  const addDraft = async () => {
    const messageId = window.prompt("ID письма");
    const body = window.prompt("Текст локального черновика");
    if (!messageId?.trim() || !body?.trim()) return;
    try { await bridge.mailDraft(messageId.trim(), body); refreshConfigured(); }
    catch (cause) { setIntegrationError(messageOf(cause)); }
  };
  return (
    <div className="stack">
      <Panel
        title="Подключённые сервисы"
        icon={<Plug size={16} />}
        aside={<span className="tag">{configured.length}</span>}
      >
        {integrationError ? <div className="notice notice--error" role="alert">{integrationError}</div> : null}
        {integrationNotice ? <div className="notice notice--warn" role="status">{integrationNotice}</div> : null}
        <form className="knowledge__form" onSubmit={(event) => void configure(event)}>
          <select aria-label="Тип интеграции" value={kind} onChange={(event) => setKind(event.target.value as typeof kind)}>
            <option value="imap">IMAP</option><option value="caldav">CalDAV</option><option value="mqtt">MQTT</option>
          </select>
          <input aria-label="Endpoint интеграции" value={endpoint} onChange={(event) => setEndpoint(event.target.value)} placeholder="imaps://host:993 или https://host/caldav" />
          <button type="submit" className="button">Сохранить выключенным</button>
          <button type="button" className="button" onClick={refreshConfigured}><RefreshCw size={13} /> Обновить</button>
        </form>
        {configured.map((item) => <div className="learning-skills" key={item.id}>
          <span>{item.kind} · {item.endpoint} · {item.enabled ? "разрешено" : "выключено"}</span>
          <span className="learning-skills__state">{item.connected ? "подключено" : "offline"} · {item.note}</span>
          <button className="button button--tiny" type="button" onClick={() => void bridge.integrationTest(item.id).catch((cause) => setIntegrationError(messageOf(cause)))}>Проверить</button>
          <button className="button button--tiny" type="button" onClick={() => void bridge.integrationRemove(item.id).then(refreshConfigured).catch((cause) => setIntegrationError(messageOf(cause)))}>Удалить</button>
        </div>)}
        <div>
          <h3>Локальные черновики писем ({drafts.length})</h3>
          <button type="button" className="button" onClick={() => void addDraft()}>Создать черновик вручную</button>
          {drafts.map((draft) => <details key={draft.id}><summary>{draft.messageId} · {new Date(draft.editedMs).toLocaleString("ru-RU")}</summary><p>{draft.body}</p></details>)}
        </div>
        {items.length > 0 ? (
          <ul className="integration-list">
            {items.map((item) => (
              <li key={item.id} className="integration">
                <div>
                  <strong>{item.name}</strong>
                  <span>{item.note}</span>
                </div>
                <StatusPill status={item.status} compact />
              </li>
            ))}
          </ul>
        ) : (
          <div className="empty empty--page">
            <Plug size={26} />
            <strong>{configured.length ? "Конфигурации сохранены" : "Интеграции не подключены"}</strong>
            <span>Конфигурации локальные; активное соединение не подтверждено.</span>
          </div>
        )}
      </Panel>
      <Panel
        title="Ещё не подключено"
        icon={<CalendarDays size={16} />}
      >
        <div className="connection__grid">
          <UnavailableCard
            title="Почта"
            note="Интеграции с почтовым сервисом в ядре нет."
            icon={<Mail size={20} />}
          />
          <UnavailableCard
            title="Календарь"
            note="Календарь-провайдера в ядре нет."
            icon={<CalendarDays size={20} />}
          />
          <UnavailableCard
            title="Заметки"
            note="Отдельного хранилища заметок нет."
            icon={<NotebookPen size={20} />}
          />
        </div>
        <p className="note">
          Адреса хранятся выключенными. IMAP/CalDAV/MQTT клиенты и credential vault не подключены; проверки возвращают честную ошибку и не отправляют сетевые запросы.
        </p>
      </Panel>
    </div>
  );
}

export function SettingsPage({
  state,
  preferences,
  onPreferencesChange,
  onPreferencesReset,
}: {
  state: SystemState | null;
  preferences: UiPreferences;
  onPreferencesChange: (patch: Partial<UiPreferences>) => void;
  onPreferencesReset: () => void;
}) {
  const [update, setUpdate] = useState<UpdateCheck | null>(null);
  const [install, setInstall] = useState<UpdateInstall | null>(null);
  const [updateBusy, setUpdateBusy] = useState(false);
  const [updateError, setUpdateError] = useState<string | null>(null);

  const loadUpdate = useCallback(async () => {
    if (!hasCore()) {
      setUpdateError(
        "Оболочка Electron не запущена: проверка обновлений недоступна.",
      );
      return;
    }
    setUpdateBusy(true);
    setUpdateError(null);
    try {
      setUpdate(await bridge.updateCheck());
    } catch (cause) {
      setUpdateError(messageOf(cause));
    } finally {
      setUpdateBusy(false);
    }
  }, []);

  const installUpdate = useCallback(async () => {
    if (!hasCore()) {
      setUpdateError(
        "Оболочка Electron не запущена: загрузка обновлений недоступна.",
      );
      return;
    }
    setUpdateBusy(true);
    setUpdateError(null);
    try {
      setInstall(await bridge.updateInstall());
    } catch (cause) {
      setUpdateError(messageOf(cause));
    } finally {
      setUpdateBusy(false);
    }
  }, []);

  return (
    <div className="page-grid">
      <InterfacePanel
        preferences={preferences}
        onChange={onPreferencesChange}
        onReset={onPreferencesReset}
      />
      <PermissionLogPanel />
      <GuardMetricsPanel />
      <Panel
        title="О приложении"
        icon={<Settings size={16} />}
        aside={<span className="tag">v{state?.version ?? "—"}</span>}
      >
        <ul className="facts">
          <li>
            <span>Версия</span>
            <strong>{state?.version ?? "—"}</strong>
          </li>
          <li>
            <span>Версия данных</span>
            <strong>{state?.schemaVersion ?? "—"}</strong>
          </li>
          <li>
            <span>Профиль ресурсов</span>
            <strong>{state?.profile ?? "—"}</strong>
          </li>
          <li>
            <span>Время работы</span>
            <strong>{state ? `${Math.floor(state.uptimeSecs / 60)} мин` : "—"}</strong>
          </li>
        </ul>
        <p className="note">
          Голос, клонированный профиль и разрешения редактируются в
          соответствующих разделах. Настройки оформления применяются сразу,
          без перезапуска окна.
        </p>
      </Panel>
      <Panel
        title="Подробности о работе приложения"
        icon={<Cpu size={16} />}
        className="span-2"
        aside={<StatusPill status={state?.core.status ?? "initializing"} compact />}
      >
        <pre className="diagnostics">{state?.core.diagnostics ?? "Диагностика недоступна."}</pre>
        {state?.core.message ? <p className="note">Сообщение: {state.core.message}</p> : null}
      </Panel>
      <Panel
        title="Обновления"
        icon={<Download size={16} />}
        className="span-2"
        aside={
          <StatusPill
            status={
              update === null
                ? "initializing"
                : update.status === "available"
                  ? "available"
                  : update.status === "upToDate"
                    ? "ready"
                    : "unavailable"
            }
            compact
          />
        }
      >
        {updateError ? (
          <div className="notice notice--error" role="alert">
            {updateError}
          </div>
        ) : null}
        {update ? (
          <>
            <ul className="facts">
              <li>
                <span>Установлено</span>
                <strong>v{update.currentVersion}</strong>
              </li>
              <li>
                <span>На GitHub</span>
                <strong>
                  {update.latestVersion ? `v${update.latestVersion}` : "—"}
                </strong>
              </li>
              <li>
                <span>Релиз</span>
                <strong>{update.title ?? "—"}</strong>
              </li>
              <li>
                <span>Файл</span>
                <strong>{update.assetName ?? "—"}</strong>
              </li>
              <li>
                <span>Размер</span>
                <strong>
                  {update.assetSize ? formatBytes(update.assetSize) : "—"}
                </strong>
              </li>
              <li>
                <span>SHA-256 (GitHub)</span>
                <strong className="mono">
                  {update.assetSha256
                    ? `${update.assetSha256.slice(0, 16)}…`
                    : "нет в релизе"}
                </strong>
              </li>
              <li>
                <span>Подпись</span>
                <strong>{signatureLabel(update.signature)}</strong>
              </li>
            </ul>
            {update.signatureNote ? (
              <p className="note">{update.signatureNote}</p>
            ) : null}
            {update.note ? <p className="note">{update.note}</p> : null}
            {update.notes ? (
              <details className="note">
                <summary>Заметки к релизу</summary>
                <pre className="diagnostics">{update.notes}</pre>
              </details>
            ) : null}
            {install ? (
              <div
                className={
                  install.status === "error"
                    ? "notice notice--error"
                    : "notice notice--ok"
                }
                role="status"
              >
                {install.status === "error"
                  ? (install.note ?? "Не удалось скачать обновление.")
                  : `Файл ${install.artifactPath ?? ""} скачан.${
                      install.nextStep ? ` ${install.nextStep}` : ""
                    }`}
              </div>
            ) : null}
          </>
        ) : !updateError ? (
          <p className="note">Проверяю GitHub…</p>
        ) : null}
        <div className="permission-log__actions">
          <button
            type="button"
            className="button button--primary"
            disabled={updateBusy}
            onClick={() => void loadUpdate()}
          >
            <RefreshCw size={13} /> Проверить обновления
          </button>
          <button
            type="button"
            className="button"
            disabled={
              updateBusy ||
              update?.status !== "available" ||
              update?.signature !== "verified"
            }
            onClick={() => void installUpdate()}
          >
            <Download size={13} /> Скачать
          </button>
          <span className="note">
            Файл сверяется с SHA-256 из подписанного манифеста: без подписи
            установка отклоняется. Установщик запускается вручную: IXI не
            перезапускает себя молча.
          </span>
        </div>
      </Panel>
      <SentinelIntegrityPanel />
      <SentinelPolicyPanel />
      <DefenderPanel />
      <SentinelEventsPanel />
      <PerformancePanel />
    </div>
  );
}

/** Оформление: токены и частота опроса применяются без перезапуска. */
function InterfacePanel({
  preferences,
  onChange,
  onReset,
}: {
  preferences: UiPreferences;
  onChange: (patch: Partial<UiPreferences>) => void;
  onReset: () => void;
}) {
  return (
    <Panel
      title="Интерфейс"
      icon={<Sparkles size={16} />}
      className="span-2"
      aside={<span className="tag">изменения сохраняются</span>}
    >
      <div className="prefs">
        <label className="pref">
          <span>Анимация</span>
          <select
            value={preferences.motion}
            onChange={(event) =>
              onChange({
                motion: event.target.value as UiPreferences["motion"],
              })
            }
          >
            <option value="system">Как в системе</option>
            <option value="full">Полная</option>
            <option value="off">Без анимаций</option>
          </select>
          <small>«Как в системе» учитывает уменьшение движения Windows.</small>
        </label>

        <label className="pref">
          <span>Свечение</span>
          <select
            value={preferences.glow}
            onChange={(event) =>
              onChange({
                glow: event.target.value as UiPreferences["glow"],
              })
            }
          >
            <option value="soft">Мягкое</option>
            <option value="strong">Усиленное</option>
            <option value="off">Выключено</option>
          </select>
          <small>Свечение карточек и значка IXI. Отключите, если хотите более спокойный вид.</small>
        </label>

        <label className="pref">
          <span>Плотность</span>
          <select
            value={preferences.density}
            onChange={(event) =>
              onChange({
                density: event.target.value as UiPreferences["density"],
              })
            }
          >
            <option value="comfortable">Обычная</option>
            <option value="compact">Компактная</option>
          </select>
          <small>Компактный режим уменьшает отступы для небольших экранов.</small>
        </label>

        <label className="pref">
          <span>Акцент</span>
          <select
            value={preferences.accent}
            onChange={(event) =>
              onChange({
                accent: event.target.value as UiPreferences["accent"],
              })
            }
          >
            <option value="violet">Фиолетовый</option>
            <option value="indigo">Индиго</option>
            <option value="cyan">Голубой</option>
          </select>
          <small>Основной цвет кнопок и выделения выбранных пунктов.</small>
        </label>

        <label className="pref">
          <span>Показатели компьютера</span>
          <select
            value={preferences.refreshMs}
            onChange={(event) =>
              onChange({
                refreshMs: Number(
                  event.target.value,
                ) as UiPreferences["refreshMs"],
              })
            }
          >
            <option value={1000}>Каждую секунду</option>
            <option value={2000}>Каждые 2 секунды</option>
            <option value={5000}>Каждые 5 секунд</option>
          </select>
          <small>Как часто обновляются показатели компьютера.</small>
        </label>

        <label className="pref pref--check">
          <span>
            <input
              type="checkbox"
              checked={preferences.transparency}
              onChange={(event) =>
                onChange({ transparency: event.target.checked })
              }
            />
            Полупрозрачные поверхности
          </span>
          <small>Отключение убирает размытие фона и повышает контраст.</small>
        </label>
      </div>

      <div className="prefs__actions">
        <button type="button" className="button" onClick={onReset}>
          <RotateCcw size={13} /> Значения по умолчанию
        </button>
        <span className="note">
          Изменения применяются сразу и сохраняются в этом профиле.
        </span>
      </div>
    </Panel>
  );
}

function onOff(value: boolean | undefined): string {  if (value === undefined) {
    return "—";
  }
  return value ? "включён" : "выключен";
}

/** Журнал решений о разрешениях (история действий ToolBridge). */
function PermissionLogPanel() {
  const [records, setRecords] = useState<PermissionDecision[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const load = useCallback(() => {
    if (!hasCore()) {
      setError("Оболочка Electron не запущена: журнал разрешений недоступен.");
      return;
    }
    setBusy(true);
    setError(null);
    bridge
      .permissionHistory()
      .then((next) => {
        setRecords(next);
      })
      .catch((cause) => {
        setError(messageOf(cause));
      })
      .finally(() => setBusy(false));
  }, []);

  useEffect(() => {
    load();
  }, [load]);

  const total = records?.length ?? 0;
  const allow = records?.filter((r) => r.decision === "allow").length ?? 0;
  const confirm = records?.filter((r) => r.decision.startsWith("confirm")).length ?? 0;
  const deny = records?.filter((r) => r.decision.startsWith("deny")).length ?? 0;

  const clear = async () => {
    if (!window.confirm("Очистить журнал решений о разрешениях? Политика не меняется.")) {
      return;
    }
    setBusy(true);
    setError(null);
    try {
      await bridge.permissionClear();
      setRecords([]);
    } catch (cause) {
      setError(messageOf(cause));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Panel
      title="Журнал разрешений"
      icon={<ShieldCheck size={16} />}
      className="span-2"
      aside={
        records ? (
          <span className="tag">
            {allow} · {confirm} · {deny}
          </span>
        ) : (
          <StatusPill status="initializing" compact />
        )
      }
    >
      {error ? (
        <div className="notice notice--error" role="alert">
          {error}
        </div>
      ) : null}
      {records && records.length > 0 ? (
        <ul className="permission-log">
          {records.slice(-24).reverse().map((record, index) => (
            <li key={`${record.atMs}-${index}`}>
              <span className={`permission-log__decision permission-log__decision--${decisionTone(record)}`}>
                {decisionLabel(record)}
              </span>
              <div className="permission-log__text">
                <strong>{record.action}</strong>
                <small>
                  {record.risk} · {record.source} · {clockTime(record.atMs)}
                  {record.reason ? ` · ${record.reason}` : ""}
                </small>
                <small className="permission-log__origin">
                  {provenanceLabel(record.provenance)}
                </small>
              </div>
            </li>
          ))}
        </ul>
      ) : records ? (
        <div className="empty">
          <ShieldCheck size={22} />
          <strong>Решений пока нет</strong>
          <span>Журнал заполняется при запросах к инструментам ядра.</span>
        </div>
      ) : (
        <p className="note">Читаю журнал…</p>
      )}
      <div className="permission-log__actions">
        <button type="button" className="button" disabled={busy || total === 0} onClick={() => void clear()}>
          Очистить журнал
        </button>
        <button type="button" className="button" disabled={busy} onClick={load}>
          <RefreshCw size={13} /> Обновить
        </button>
        <span className="note">
          Разрешения, которые ранее были подтверждены, здесь не сбрасываются —
          очищается только запись о решениях.
        </span>
      </div>
    </Panel>
  );
}

function decisionTone(record: PermissionDecision): "ok" | "warn" | "err" {
  if (record.decision === "allow") {
    return "ok";
  }
  if (record.decision.startsWith("deny")) {
    return "err";
  }
  return "warn";
}

function decisionLabel(record: PermissionDecision): string {
  if (record.decision === "allow") {
    return "Разрешено";
  }
  if (record.decision.startsWith("deny")) {
    return "Отказ";
  }
  return "Подтверждение";
}

/**
 * Откуда выросло действие — видно в журнале явно.
 *
 * Без этой строки журнал выглядит как список «кто что нажал», и потерять
 * разницу между «просьба пользователя» и «инструкция со страницы» легко.
 */
function provenanceLabel(provenance: PermissionDecision["provenance"]): string {
  switch (provenance) {
    case "trusted":
      return "источник: ваша просьба";
    case "untrusted":
      return "источник: внешние данные (экран, страница, файл)";
    case "user_confirmed":
      return "источник: подтверждено вами лично";
  }
}

/**
 * Состояние подписи релиза — словами, а не кодом.
 *
 * «Не удалось проверить» и «нет подписи» — разные вещи: первое означает
 * сетевую проблему, второе — что релиз неподписан и установка будет
 * отклонена. Пользователь должен видеть разницу.
 */
function signatureLabel(signature: string): string {
  switch (signature) {
    case "verified":
      return "проверена";
    case "unsigned":
      return "нет в релизе";
    case "invalid":
      return "не принята";
    case "unconfigured":
      return "проверка не настроена";
    case "unavailable":
      return "не удалось проверить";
    default:
      return "не проверялась";
  }
}

/** Метрика ложных срабатываний защитного контура. */
function GuardMetricsPanel() {
  const [metrics, setMetrics] = useState<GuardMetrics | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const load = useCallback(() => {
    if (!hasCore()) {
      setError("Оболочка Electron не запущена: метрика Guard недоступна.");
      return;
    }
    setBusy(true);
    setError(null);
    bridge
      .guardMetrics()
      .then((next) => setMetrics(next))
      .catch((cause) => setError(messageOf(cause)))
      .finally(() => setBusy(false));
  }, []);

  useEffect(() => {
    load();
  }, [load]);

  const rate = metrics
    ? Math.round(metrics.falsePositiveRate * 100)
    : null;

  const classify = async (verdict: "false_positive" | "confirmed") => {
    setBusy(true);
    setError(null);
    try {
      await bridge.guardClassify(verdict);
      const next = await bridge.guardMetrics();
      setMetrics(next);
    } catch (cause) {
      setError(messageOf(cause));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Panel
      title="Защитный контур"
      icon={<ShieldCheck size={16} />}
      className="span-2"
      aside={
        metrics && metrics.total > 0 ? (
          <span className="tag mono">
            ложных: {rate ?? 0} % · ожидает: {metrics.pending}
          </span>
        ) : (
          <StatusPill status="initializing" compact />
        )
      }
    >
      {error ? (
        <div className="notice notice--error" role="alert">
          {error}
        </div>
      ) : null}
      {metrics ? (
        <>
          <div className="metrics-pair metrics-pair--wide">
            <div>
              <span className="big">{metrics.total}</span>
              <span className="muted">детекций</span>
            </div>
            <div>
              <span className="big">{metrics.confirmed}</span>
              <span className="muted">подтверждено</span>
            </div>
            <div>
              <span className="big">{metrics.falsePositive}</span>
              <span className="muted">ложных</span>
            </div>
            <div>
              <span className="big">{metrics.pending}</span>
              <span className="muted">ждут проверки</span>
            </div>
          </div>
          <p className="note">
            Доля ложных среди классифицированных:{" "}
            <strong>{rate ?? 0} %</strong>. Guard сам не решает, было ли
            срабатывание ложным — это делает оператор.
          </p>
          <div className="permission-log__actions">
            <button
              type="button"
              className="button"
              disabled={busy || metrics.pending === 0}
              onClick={() => void classify("confirmed")}
            >
              Подтвердить проверку
            </button>
            <button
              type="button"
              className="button"
              disabled={busy || metrics.pending === 0}
              onClick={() => void classify("false_positive")}
            >
              Отметить ложным
            </button>
            <button type="button" className="button" disabled={busy} onClick={load}>
              <RefreshCw size={13} /> Обновить
            </button>
          </div>
        </>
      ) : (
        <p className="note">Читаю метрику…</p>
      )}
    </Panel>
  );
}

/** Панель «Защита Windows»: статус Defender только для чтения. */
function DefenderPanel() {
  const [status, setStatus] = useState<DefenderStatus | null>(null);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(() => {
    if (!hasCore()) {
      setError("Оболочка Electron не запущена: статус Defender недоступен.");
      return;
    }
    setStatus(null);
    setError(null);
    bridge
      .sentinelDefender()
      .then(setStatus)
      .catch((cause) => setError(messageOf(cause)));
  }, []);

  useEffect(() => {
    load();
  }, [load]);

  return (
    <Panel
      title="Защита Windows"
      icon={<ShieldCheck size={16} />}
      className="span-2"
      aside={
        <button className="button" onClick={load}>
          <RefreshCw size={13} /> Обновить
        </button>
      }
    >
      {error ? <p className="note">{error}</p> : null}
      {status === null ? (
        !error && <p className="note">Чтение статуса Defender…</p>
      ) : status.available ? (
        <>
          <ul className="facts">
            <li>
              <span>Антивирус</span>
              <strong>{onOff(status.antivirusEnabled)}</strong>
            </li>
            <li>
              <span>Защита в реальном времени</span>
              <strong>{onOff(status.realTimeProtectionEnabled)}</strong>
            </li>
            <li>
              <span>Служба Defender</span>
              <strong>{onOff(status.serviceEnabled)}</strong>
            </li>
            <li>
              <span>Возраст подписей</span>
              <strong>
                {status.signatureAgeDays === undefined
                  ? "—"
                  : `${status.signatureAgeDays} дн.`}
              </strong>
            </li>
          </ul>
          <p className="note">
            Статус прочитан через официальный командлет и только отображается:
            настройки защиты не меняются. События журнала Windows и ETW в
            Sentinel пока не поступают.
          </p>
        </>
      ) : (
        <p className="note">
          {status.note ?? "Статус Defender недоступен на этой системе."}
        </p>
      )}
    </Panel>
  );
}

const MEASURE_LABEL: Record<string, string> = {
  startup: "Запуск",
  idle: "Покой",
  voice: "Голос",
  model: "Модель",
  "multi-task": "Мультизадач",
};

/** Панель «Производительность»: фактические измерения ядра за сессию. */
function PerformancePanel() {
  const [metrics, setMetrics] = useState<PerformanceMetrics | null>(null);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(() => {
    if (!hasCore()) {
      setError("Оболочка Electron не запущена: измерения недоступны.");
      return;
    }
    bridge
      .performanceMetrics()
      .then((next) => {
        setMetrics(next);
        setError(null);
      })
      .catch((cause) => setError(messageOf(cause)));
  }, []);

  useEffect(() => {
    load();
  }, [load]);

  return (
    <Panel
      title="Производительность"
      icon={<Cpu size={16} />}
      className="span-2"
      aside={
        <button className="button" onClick={load}>
          <RefreshCw size={13} /> Обновить
        </button>
      }
    >
      {error ? <p className="note">{error}</p> : null}
      {metrics ? (
        <>
          <ul className="facts">
            <li>
              <span>Максимум памяти приложения</span>
              <strong>{formatBytes(metrics.peakProcessRam)}</strong>
            </li>
            <li>
              <span>Свободная память в среднем</span>
              <strong>{formatBytes(metrics.averageAvailableRam)}</strong>
            </li>
            <li>
              <span>Вся память компьютера</span>
              <strong>{formatBytes(metrics.systemTotalRam)}</strong>
            </li>
            <li>
              <span>Точек измерений</span>
              <strong>{metrics.points.length}</strong>
            </li>
          </ul>
          {metrics.points.length === 0 ? (
            <p className="note">
              Точек нет: они появляются при запуске, голосовом синтезе и
              тяжёлых задачах.
            </p>
          ) : (
            <div className="table-wrap">
              <table className="memory-table">
                <thead>
                  <tr>
                    <th scope="col">Точка</th>
                    <th scope="col">Время</th>
                    <th scope="col" className="memory-table__num">
                      Память приложения
                    </th>
                    <th scope="col" className="memory-table__num">
                      Доступно
                    </th>
                  </tr>
                </thead>
                <tbody>
                  {metrics.points.map((point, index) => (
                    <tr key={`${point.kind}-${point.at}-${index}`}>
                      <td>{MEASURE_LABEL[point.kind] ?? point.kind}</td>
                      <td className="mono">
                        {new Date(point.at).toLocaleTimeString("ru-RU")}
                      </td>
                      <td className="memory-table__num mono">
                        {formatBytes(point.processRam)}
                      </td>
                      <td className="memory-table__num mono">
                        {formatBytes(point.availableRam)}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
          <p className="note">
            Это фактические значения текущей сессии (sysinfo), без прогнозов и
            синтетических чисел.
          </p>
        </>
      ) : (
        !error && <p className="note">Загрузка измерений…</p>
      )}
    </Panel>
  );
}

/** Панель «События Sentinel»: последние записи истории из ядра. */
function SentinelEventsPanel() {
  const [events, setEvents] = useState<SentinelEvent[] | null>(null);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(() => {
    if (!hasCore()) {
      setError("Оболочка Electron не запущена: история Sentinel недоступна.");
      return;
    }
    bridge
      .sentinelHistory(50)
      .then((items) => {
        setEvents(items);
        setError(null);
      })
      .catch((cause) => setError(messageOf(cause)));
  }, []);

  useEffect(() => {
    load();
  }, [load]);

  return (
    <Panel
      title="События Sentinel"
      icon={<ShieldCheck size={16} />}
      className="span-2"
      aside={
        <button className="button" onClick={load}>
          <RefreshCw size={13} /> Обновить
        </button>
      }
    >
      {error ? (
        <p className="note">{error}</p>
      ) : events === null ? (
        <p className="note">Загрузка истории…</p>
      ) : events.length === 0 ? (
        <p className="note">
          История пуста: движок Sentinel неактивен или ещё не записал событий.
        </p>
      ) : (
        <table className="sentinel-table">
          <thead>
            <tr>
              <th>Время</th>
              <th>Тип</th>
              <th>Источник</th>
              <th>Задача</th>
              <th>Данные</th>
            </tr>
          </thead>
          <tbody>
            {events.map((event) => (
              <tr key={event.id}>
                <td className="mono">
                  {new Date(event.timestampMs).toLocaleTimeString()}
                </td>
                <td className="mono">{event.kind}</td>
                <td>{event.source}</td>
                <td>{event.taskId ?? "—"}</td>
                <td className="sentinel-table__payload">
                  {event.payload ?? "—"}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </Panel>
  );
}

const DATASET_SOURCES = [
  {
    domain: "task_history",
    title: "История задач",
    note: "Какие задачи выполнялись и чем закончились",
  },
  {
    domain: "tool_results",
    title: "Результаты инструментов",
    note: "Успешные и неуспешные вызовы ToolBridge",
  },
  {
    domain: "rules",
    title: "Правила и коррекции",
    note: "Подтверждённые пользователем поправки",
  },
  {
    domain: "statistics",
    title: "Статистика",
    note: "Повторяемые сценарии и частота действий",
  },
];

const STAGES = [
  {
    title: "Сбор опыта",
    note: "Накопление паттернов из действий и источников (работает)",
  },
  {
    title: "Оценка качества",
    note: "Сравнение с эталоном и отбраковка",
  },
  {
    title: "Пробный прогон",
    note: "Изолированно, без влияния на ответы",
  },
  {
    title: "Закрепление или откат",
    note: "Изменения принимаются только при выигрыше",
  },
];

export function LearningPage({ state }: { state: SystemState | null }) {
  const memory = state?.memory;
  const [skills, setSkills] = useState<LearningSkill[] | null>(null);
  const [experiments, setExperiments] = useState<LearningExperiment[] | null>(null);
  const [candidates, setCandidates] = useState<TrainingCandidate[] | null>(null);
  const [rules, setRules] = useState<LearningRule[] | null>(null);
  const [ruleOutcome, setRuleOutcome] = useState<RuleEvaluationOutcome | null>(null);
  const [evaluating, setEvaluating] = useState<string | null>(null);
  const [learningError, setLearningError] = useState<string | null>(null);
  const [historyQuery, setHistoryQuery] = useState("");
  const [historyHits, setHistoryHits] = useState<ConversationHit[] | null>(null);
  const [historyBusy, setHistoryBusy] = useState(false);
  const [historyError, setHistoryError] = useState<string | null>(null);
  const [historyEnabled, setHistoryEnabled] = useState<boolean | null>(null);
  const [historyCount, setHistoryCount] = useState<number | null>(null);
  const [historySince, setHistorySince] = useState("");
  const [historyUntil, setHistoryUntil] = useState("");
  const [historyRetentionDays, setHistoryRetentionDays] = useState("365");
  const [historyRetentionCount, setHistoryRetentionCount] = useState<number | null>(null);
  const [clipboardSettings, setClipboardSettings] = useState<ClipboardSettings | null>(null);
  const [clipboardAuto, setClipboardAuto] = useState<{ enabled: boolean; pollMs: number; note: string } | null>(null);
  const [clipboardItems, setClipboardItems] = useState<ClipboardItem[] | null>(null);
  const [clipboardQuery, setClipboardQuery] = useState("");
  const [clipboardApp, setClipboardApp] = useState("");
  const [clipboardError, setClipboardError] = useState<string | null>(null);
  const [clipboardBusy, setClipboardBusy] = useState(false);
  const [clipboardExclusions, setClipboardExclusions] = useState<string[]>([]);
  const [macros, setMacros] = useState<import("../lib/types").UserMacro[]>([]);
  const [macroName, setMacroName] = useState("");
  const [macroSteps, setMacroSteps] = useState('[{"tool":"timer.set","args":{"minutes":5}}]');
  const [promptRuns, setPromptRuns] = useState<import("../lib/types").PromptEvalRun[]>([]);
  const [schedules, setSchedules] = useState<import("../lib/types").ScheduleDraft[]>([]);
  useEffect(() => {
    bridge.memoryHistoryStatus().then((status) => { setHistoryEnabled(status.enabled); setHistoryCount(status.count); setHistoryRetentionDays(String(status.retentionDays)); }).catch((cause) => setHistoryError(messageOf(cause)));
    bridge.clipboardHistoryStatus().then(setClipboardSettings).catch((cause) => setClipboardError(messageOf(cause)));
    bridge.clipboardHistoryAutoStatus().then(setClipboardAuto).catch((cause) => setClipboardError(messageOf(cause)));
    bridge.clipboardHistoryExclusions().then(setClipboardExclusions).catch((cause) => setClipboardError(messageOf(cause)));
    bridge.macroList().then(setMacros).catch((cause) => setLearningError(messageOf(cause)));
    bridge.promptEvalRuns().then(setPromptRuns).catch((cause) => setLearningError(messageOf(cause)));
    bridge.scheduleDrafts().then(setSchedules).catch((cause) => setLearningError(messageOf(cause)));
  }, []);
  const captureClipboard = async () => {
    setClipboardBusy(true);
    try {
      const id = await bridge.clipboardHistoryCapture();
      setClipboardError(id === null ? "Не сохранено: история выключена, приложение исключено или содержимое похоже на секрет." : null);
    } catch (cause) {
      setClipboardError(messageOf(cause));
    } finally {
      setClipboardBusy(false);
    }
  };
  const searchClipboard = async (event: FormEvent) => {
    event.preventDefault();
    if (!clipboardQuery.trim()) return;
    try {
      setClipboardItems(await bridge.clipboardHistorySearch(clipboardQuery.trim(), 100));
      setClipboardError(null);
    } catch (cause) {
      setClipboardError(messageOf(cause));
    }
  };
  const toggleClipboard = async () => {
    if (!clipboardSettings) return;
    if (clipboardSettings.enabled && !window.confirm("Выключить историю буфера? Незакреплённые записи будут удалены.")) return;
    try {
      setClipboardSettings(await bridge.clipboardHistorySettings(!clipboardSettings.enabled));
      if (clipboardSettings.enabled && clipboardAuto?.enabled) {
        await bridge.clipboardHistoryAutoCapture(false);
        setClipboardAuto(await bridge.clipboardHistoryAutoStatus());
      }
      setClipboardItems(null);
    } catch (cause) {
      setClipboardError(messageOf(cause));
    }
  };
  const toggleClipboardAuto = async () => {
    if (!clipboardSettings?.enabled) {
      setClipboardError("Сначала включите основную opt-in историю буфера.");
      return;
    }
    try {
      const result = await bridge.clipboardHistoryAutoCapture(!clipboardAuto?.enabled, clipboardAuto?.pollMs ?? 1500);
      setClipboardAuto(await bridge.clipboardHistoryAutoStatus());
      setClipboardError(result.enabled ? null : "Автоматический сбор выключен.");
    } catch (cause) {
      setClipboardError(messageOf(cause));
    }
  };
  const excludeClipboardApp = async (event: FormEvent) => {
    event.preventDefault();
    if (!clipboardApp.trim()) return;
    try {
      const exclusions = await bridge.clipboardHistoryExclude(clipboardApp.trim(), true);
      setClipboardExclusions(exclusions);
      setClipboardApp("");
      setClipboardError("Приложение добавлено в исключения; его сохранённые фрагменты удалены.");
    } catch (cause) {
      setClipboardError(messageOf(cause));
    }
  };
  const toggleHistory = async () => {
    if (historyEnabled && !window.confirm("Выключить историю и удалить все сохранённые реплики из её индекса?")) return;
    try {
      const status = await bridge.memoryHistorySettings(!historyEnabled);
      setHistoryEnabled(status.enabled);
      setHistoryCount(status.count);
      setHistoryHits(null);
      setHistoryError(null);
    } catch (cause) {
      setHistoryError(messageOf(cause));
    }
  };
  const clearHistory = async () => {
    if (!window.confirm("Полностью удалить сохранённую историю диалогов? Это нельзя отменить.")) return;
    try {
      await bridge.memoryHistoryClear();
      setHistoryHits(null);
      setHistoryError(null);
    } catch (cause) {
      setHistoryError(messageOf(cause));
    }
  };
  const searchHistory = async (event: FormEvent) => {
    event.preventDefault();
    if (!historyQuery.trim()) return;
    setHistoryBusy(true);
    setHistoryError(null);
    try {
      const sinceMs = historySince ? new Date(historySince).getTime() : undefined;
      const untilMs = historyUntil ? new Date(historyUntil).getTime() : undefined;
      setHistoryHits(await bridge.memoryHistorySearch(historyQuery.trim(), { sinceMs, untilMs, limit: 50 }));
    } catch (cause) {
      setHistoryError(messageOf(cause));
    } finally {
      setHistoryBusy(false);
    }
  };
  const pruneHistory = async () => {
    const days = Number(historyRetentionDays);
    if (!Number.isInteger(days) || days < 1 || days > 3650) {
      setHistoryError("Срок хранения должен быть от 1 до 3650 дней.");
      return;
    }
    try {
      setHistoryRetentionCount(await bridge.memoryHistoryRetention(days));
      setHistoryError(null);
    } catch (cause) {
      setHistoryError(messageOf(cause));
    }
  };
  const forgetHistoryHit = async (id: number) => {
    if (!window.confirm("Удалить эту реплику из истории поиска?")) return;
    try {
      await bridge.memoryHistoryForget(id);
      setHistoryHits((items) => items?.filter((item) => item.id !== id) ?? null);
    } catch (cause) {
      setHistoryError(messageOf(cause));
    }
  };
  const saveMacroDraft = async (event: FormEvent) => {
    event.preventDefault();
    try {
      const steps = JSON.parse(macroSteps) as Array<{ tool: string; args: Record<string, unknown> }>;
      await bridge.macroSave(macroName, steps);
      setMacros(await bridge.macroList());
      setMacroName("");
      setLearningError(null);
    } catch (cause) { setLearningError(messageOf(cause)); }
  };
  const inspectMacro = async (id: string) => {
    try {
      const result = await bridge.macroPreview(id);
      setLearningError(result.note);
    } catch (cause) { setLearningError(messageOf(cause)); }
  };
  const recordPromptEval = async () => {
    const datasetId = window.prompt("Версия набора запросов", "manual-v1");
    if (!datasetId) return;
    const candidateA = window.prompt("Конфигурация A", "prompt-a");
    const candidateB = window.prompt("Конфигурация B", "prompt-b");
    if (!candidateA || !candidateB) return;
    const qualityA = Number(window.prompt("Качество A (0–1)", "0.5"));
    const qualityB = Number(window.prompt("Качество B (0–1)", "0.5"));
    const latencyA = Number(window.prompt("Задержка A (мс)", "0"));
    const latencyB = Number(window.prompt("Задержка B (мс)", "0"));
    if ([qualityA, qualityB, latencyA, latencyB].some((value) => !Number.isFinite(value))) {
      setLearningError("Метрики должны быть числами.");
      return;
    }
    try {
      await bridge.promptEvalSave(datasetId, candidateA, candidateB, {
        a: { quality: qualityA, latencyMs: latencyA, tokens: 0, errors: 0, cancelled: false },
        b: { quality: qualityB, latencyMs: latencyB, tokens: 0, errors: 0, cancelled: false },
      }, 0);
      setPromptRuns(await bridge.promptEvalRuns());
      setLearningError("Сохранены введённые метрики, но модельный прогон не выполнялся автоматически.");
    } catch (cause) { setLearningError(messageOf(cause)); }
  };
  const addScheduleDraft = async () => {
    const name = window.prompt("Название расписания");
    const when = window.prompt("Дата и время (например 2026-11-10T09:00)");
    if (!name || !when) return;
    const atMs = new Date(when).getTime();
    if (!Number.isFinite(atMs) || atMs <= Date.now()) { setLearningError("Задайте корректный момент в будущем."); return; }
    try {
      await bridge.scheduleDraft(name, { trigger: { kind: "at", atMs }, action: { kind: "notify", args: { message: name } } });
      setSchedules(await bridge.scheduleDrafts());
    } catch (cause) { setLearningError(messageOf(cause)); }
  };
  const loadLearning = useCallback(() => {
    if (!hasCore()) {
      setLearningError("Оболочка Electron не запущена: данные обучения недоступны.");
      return;
    }
    Promise.all([
      bridge.learningSkills(),
      bridge.learningExperiments(),
      bridge.learningCandidates(),
      bridge.learningRules(),
    ])
      .then(([nextSkills, nextExperiments, nextCandidates, nextRules]) => {
        setSkills(nextSkills);
        setExperiments(nextExperiments);
        setCandidates(nextCandidates);
        setRules(nextRules);
        setLearningError(null);
      })
      .catch((cause) => setLearningError(messageOf(cause)));
  }, []);

  useEffect(() => {
    loadLearning();
  }, [loadLearning]);
  const [evolution, setEvolution] = useState<EvolutionSnapshot | null>(null);
  const loadEvolution = useCallback(() => {
    if (!hasCore()) {
      return;
    }
    bridge
      .evolutionSnapshot()
      .then(setEvolution)
      .catch(() => setEvolution(null));
  }, []);
  useEffect(() => {
    loadEvolution();
  }, [loadEvolution]);
  const [exporting, setExporting] = useState(false);
  const readyTotal = (candidates ?? []).filter((candidate) => candidate.ready).length;
  const exportDataset = () => {
    setExporting(true);
    bridge
      .learningDataset(500)
      .then((samples) => {
        if (samples.length === 0) {
          setLearningError("В датасете нет готовых записей.");
          return;
        }
        const jsonl = samples.map((sample) => JSON.stringify(sample)).join("\n");
        const url = URL.createObjectURL(
          new Blob([jsonl], { type: "application/x-ndjson" }),
        );
        const link = document.createElement("a");
        link.href = url;
        link.download = "ixi-dataset.jsonl";
        link.click();
        URL.revokeObjectURL(url);
        setLearningError(null);
      })
      .catch((cause) => setLearningError(messageOf(cause)))
      .finally(() => setExporting(false));
  };
  const [busySkill, setBusySkill] = useState<string | null>(null);
  const transitionSkill = (
    id: string,
    action: "test" | "approve" | "disable",
  ) => {
    setBusySkill(id);
    bridge
      .learningSkillTransition(id, action)
      .then(() => loadLearning())
      .catch((cause) => setLearningError(messageOf(cause)))
      .finally(() => setBusySkill(null));
  };
  const rollbackSkill = (id: string) => {
    setBusySkill(id);
    bridge
      .learningSkillRollback(id)
      .then(() => loadLearning())
      .catch((cause) => setLearningError(messageOf(cause)))
      .finally(() => setBusySkill(null));
  };
  const evaluateRule = (name: string) => {
    setEvaluating(name);
    bridge
      .learningEvaluateRule(name)
      .then((outcome) => {
        setRuleOutcome(outcome);
        setLearningError(null);
        loadLearning();
      })
      .catch((cause) => setLearningError(messageOf(cause)))
      .finally(() => setEvaluating(null));
  };
  const candidateStats = new Map<string, { ready: number; total: number }>();  for (const candidate of candidates ?? []) {
    const stats = candidateStats.get(candidate.category) ?? { ready: 0, total: 0 };
    stats.total += 1;
    if (candidate.ready) {
      stats.ready += 1;
    }
    candidateStats.set(candidate.category, stats);
  }
  const counts = new Map(
    (memory?.breakdown ?? []).map((item) => [item.domain, item.count]),
  );
  const datasetRecords = DATASET_SOURCES.reduce(
    (sum, source) => sum + (counts.get(source.domain) ?? 0),
    0,
  );
  const memoryReady = memory?.status === "ready";
  const stateReady = state !== null;
  const checks = [
    {
      title: "Память ядра",
      ready: memoryReady,
      note: memoryReady ? "доступна" : "нет",
    },
    {
      title: "Журнал событий",
      ready: stateReady,
      note: stateReady ? "доступен" : "нет",
    },
    { title: "Оценка и откат", ready: true, note: "на исправлениях" },
    { title: "Политика данных", ready: false, note: "не утверждена" },
  ];
  const readyCount = checks.filter((check) => check.ready).length;
  const learningStatus = state?.learning.status ?? "unavailable";

  return (
    <div className="stack learning-page">
      <Panel title="Поиск по истории диалогов" icon={<Search size={16} />}>
        <p className="note">
          Индексируются только введённые в чат сообщения и ответы IXI. Поиск локальный и защищён
          шифрованием базы памяти. Сбор выключен по умолчанию; выключение очищает индекс.
        </p>
        <div className="permission-log__actions">
          <button type="button" className="button" onClick={() => void toggleHistory()} disabled={historyEnabled === null}>
            {historyEnabled ? "Выключить и очистить историю" : "Включить локальную историю"}
          </button>
          <span className="note">Сейчас: {historyEnabled === null ? "загрузка" : historyEnabled ? `включена · ${historyCount ?? "—"} записей · ${historyRetentionDays} дней` : "выключена"}</span>
          <button type="button" className="button" onClick={() => void clearHistory()} disabled={!historyEnabled}>
            <Trash2 size={13} /> Очистить всё
          </button>
        </div>
        <form className="knowledge__form" onSubmit={(event) => void searchHistory(event)}>
          <input aria-label="Поиск по истории" placeholder="Найти в истории диалогов…"
            value={historyQuery} onChange={(event) => setHistoryQuery(event.target.value)} />
          <button type="submit" className="button" disabled={historyBusy || !historyEnabled || !historyQuery.trim()}>
            <Search size={13} /> {historyBusy ? "Ищу…" : "Искать"}
          </button>
        </form>
        <div className="knowledge__form">
          <label>С даты <input type="datetime-local" value={historySince} onChange={(event) => setHistorySince(event.target.value)} /></label>
          <label>По дату <input type="datetime-local" value={historyUntil} onChange={(event) => setHistoryUntil(event.target.value)} /></label>
          <label>Хранить, дней <input type="number" min={1} max={3650} value={historyRetentionDays} onChange={(event) => setHistoryRetentionDays(event.target.value)} /></label>
          <button type="button" className="button" disabled={!historyEnabled} onClick={() => void pruneHistory()}>Удалить старое</button>
          {historyRetentionCount !== null ? <span className="note">Удалено реплик: {historyRetentionCount}</span> : null}
        </div>
        {historyError ? <p className="note">{historyError}</p> : null}
        {historyHits ? historyHits.length > 0 ? (
          <ul className="chunk-results">
            {historyHits.map((hit) => (
              <li key={hit.id}>
                <span className="mono muted">{hit.kind} · {new Date(hit.atMs).toLocaleString("ru-RU")}</span>
                <p>{hit.content}</p>
                <button type="button" className="button button--tiny" onClick={() => void forgetHistoryHit(hit.id)}>
                  <Trash2 size={12} /> Удалить из истории
                </button>
              </li>
            ))}
          </ul>
        ) : <p className="note">Совпадений в истории нет.</p> : null}
      </Panel>
      <Panel title="История буфера обмена" icon={<NotebookPen size={16} />}>
        <p className="note">
          Запись только по кнопке, выключена по умолчанию. Данные лежат в зашифрованной БД;
          строки вида password/token/api_key автоматически отбрасываются.
        </p>
        <div className="permission-log__actions">
          <button type="button" className="button" disabled={!clipboardSettings} onClick={() => void toggleClipboard()}>
            {clipboardSettings?.enabled ? "Выключить сбор" : "Включить сбор"}
          </button>
          <span className="note">{clipboardSettings?.enabled ? "включена" : clipboardSettings ? "выключена" : "загрузка"} · {clipboardSettings?.retentionDays ?? 7} дн. · лимит {clipboardSettings?.maxItems ?? 500}</span>
          <button type="button" className="button" disabled={!clipboardSettings?.enabled || clipboardBusy} onClick={() => void captureClipboard()}>
            {clipboardBusy ? "Сохраняю…" : "Сохранить текущий текст"}
          </button>
          <button type="button" className="button" disabled={!clipboardSettings?.enabled} onClick={() => void toggleClipboardAuto()}>
            {clipboardAuto?.enabled ? "Выключить автоопрос" : "Включить автоопрос"}
          </button>
          <span className="note">{clipboardAuto?.note ?? "Автоопрос выключен"} · интервал {clipboardAuto?.pollMs ?? 1500} мс</span>
          <button type="button" className="button" disabled={!clipboardSettings?.enabled} onClick={() => {
            if (!window.confirm("Удалить все сохранённые фрагменты буфера?")) return;
            void bridge.clipboardHistoryClear().then(() => setClipboardItems([])).catch((cause) => setClipboardError(messageOf(cause)));
          }}><Trash2 size={13} /> Очистить всё</button>
        </div>
        <form className="knowledge__form" onSubmit={(event) => void excludeClipboardApp(event)}>
          <input aria-label="Исключить приложение" placeholder="Исключить executable, например KeePass.exe"
            value={clipboardApp} onChange={(event) => setClipboardApp(event.target.value)} />
          <button type="submit" className="button" disabled={!clipboardApp.trim()}><ShieldCheck size={13} /> Исключить</button>
        </form>
        {clipboardExclusions.length > 0 ? <ul className="plain-list">
          {clipboardExclusions.map((executable) => <li key={executable}>
            <span className="mono">{executable}</span>
            <button type="button" className="button button--tiny" onClick={() => void bridge.clipboardHistoryExclude(executable, false).then(setClipboardExclusions).catch((cause) => setClipboardError(messageOf(cause)))}>
              Убрать исключение
            </button>
          </li>)}
        </ul> : null}
        <form className="knowledge__form" onSubmit={(event) => void searchClipboard(event)}>
          <input aria-label="Поиск буфера обмена" placeholder="Поиск по сохранённым фрагментам…"
            value={clipboardQuery} onChange={(event) => setClipboardQuery(event.target.value)} />
          <button type="submit" className="button" disabled={!clipboardSettings?.enabled || !clipboardQuery.trim()}><Search size={13} /> Найти</button>
        </form>
        {clipboardError ? <p className="note" role="status">{clipboardError}</p> : null}
        {clipboardItems?.map((item) => (
          <div className="learning-skills" key={item.id}>
            <span>{item.content}</span>
            <span className="learning-skills__state">{item.sourceApp} · {new Date(item.capturedMs).toLocaleString("ru-RU")}</span>
            <button className="button button--tiny" type="button" onClick={() => void bridge.clipboardHistoryPin(item.id, !item.pinned).then(() => bridge.clipboardHistorySearch(clipboardQuery, 100).then(setClipboardItems)).catch((cause) => setClipboardError(messageOf(cause)))}>
              {item.pinned ? "Открепить" : "Закрепить"}
            </button>
            <button className="button button--tiny" type="button" onClick={() => void bridge.clipboardHistoryForget(item.id).then(() => setClipboardItems((items) => items?.filter((entry) => entry.id !== item.id) ?? null)).catch((cause) => setClipboardError(messageOf(cause)))}>
              <Trash2 size={12} /> Удалить
            </button>
          </div>
        ))}
      </Panel>
      <Panel title="Черновики RPA-макросов" icon={<Play size={16} />}>
        <p className="note">Макросы сохраняются выключенными; включение — согласие человека. Хранилище и исполнитель принимают только allowlist безопасных инструментов, каждый шаг проходит матрицу разрешений, первый сбой останавливает запуск, файловые шаги отменяются командой file.undo.</p>
        <form className="knowledge__form macro-draft-form" onSubmit={(event) => void saveMacroDraft(event)}>
          <input aria-label="Название макроса" value={macroName} onChange={(event) => setMacroName(event.target.value)} placeholder="Название черновика" />
          <textarea aria-label="Шаги макроса JSON" value={macroSteps} onChange={(event) => setMacroSteps(event.target.value)} rows={3} />
          <button className="button" type="submit" disabled={!macroName.trim()}>Сохранить отключённым</button>
        </form>
        {macros.map((macro) => <div className="learning-skills" key={macro.id}>
          <span>{macro.name} · {macro.enabled ? "включён" : "выключен"} · v{macro.version}</span>
          <button className="button button--tiny" onClick={() => void bridge.macroSetEnabled(macro.id, !macro.enabled).then(() => bridge.macroList()).then(setMacros).catch((cause) => setLearningError(messageOf(cause)))}>{macro.enabled ? "Отключить" : "Включить"}</button>
          <button className="button button--tiny" onClick={() => void inspectMacro(macro.id)}>Предпросмотр</button>
          <button className="button button--tiny" onClick={() => void bridge.macroRun(macro.id, true).catch((cause) => setLearningError(messageOf(cause)))}>Запустить с подтверждением</button>
          <button className="button button--tiny" onClick={() => void bridge.macroDelete(macro.id).then(() => bridge.macroList()).then(setMacros).catch((cause) => setLearningError(messageOf(cause)))}><Trash2 size={12} /> Удалить</button>
        </div>)}
      </Panel>
      <Panel title="Сравнение вариантов A/B" icon={<Sparkles size={16} />}>
        <p className="note">Сохранение не запускает модели: введите результаты реального парного прогона одного датасета. Эксперименты не меняют production-настройки.</p>
        <button className="button" onClick={() => void recordPromptEval()}>Внести результаты прогона</button>
        {promptRuns.map((run) => <details key={run.id}><summary>{run.datasetId} · {run.candidateA} vs {run.candidateB} · seed {run.seed}</summary><pre className="diagnostics">{JSON.stringify(run.metrics, null, 2)}</pre></details>)}
      </Panel>
      <Panel title="Расписания уведомлений" icon={<CalendarDays size={16} />}>
        <p className="note">Через интерфейс создаются одноразовые уведомления. Ядро поддерживает также действия tool и macro, триггеры daily/weekly/every/file_changed/startup и политики пропусков; power actions и resume недоступны.</p>
        <button className="button" onClick={() => void addScheduleDraft()}>Добавить одноразовый черновик</button>
        {schedules.map((schedule) => <div className="learning-skills" key={schedule.id}>
          <span>{schedule.name} · {schedule.enabled ? `активно до ${schedule.nextRunMs ? new Date(schedule.nextRunMs).toLocaleString("ru-RU") : "выполнения"}` : "выключено"} · {JSON.stringify(schedule.specification)}</span>
          {!schedule.enabled && <button className="button button--tiny" onClick={() => void bridge.scheduleSetEnabled(schedule.id, true).then(() => bridge.scheduleDrafts()).then(setSchedules).catch((cause) => setLearningError(messageOf(cause)))}>Включить</button>}
          {schedule.enabled && <button className="button button--tiny" onClick={() => void bridge.scheduleSetEnabled(schedule.id, false).then(() => bridge.scheduleDrafts()).then(setSchedules).catch((cause) => setLearningError(messageOf(cause)))}>Отключить</button>}
          {!schedule.enabled && <button className="button button--tiny" onClick={() => void bridge.scheduleDelete(schedule.id).then(() => bridge.scheduleDrafts()).then(setSchedules).catch((cause) => setLearningError(messageOf(cause)))}><Trash2 size={12} /> Удалить</button>}
        </div>)}
      </Panel>
      <Panel
        title="Как IXI становится лучше"
        icon={<Sparkles size={16} />}
        aside={
          evolution ? (
            <span className="tag">прогресс {Math.round(evolution.overall * 100)}%</span>
          ) : undefined
        }
      >
        {evolution ? (
          <>
            <div className="metrics-pair metrics-pair--big">
              <div>
                <span className="value">{evolution.economy.level}</span>
                <span className="label">Уровень</span>
              </div>
              <div>
                <span className="value">{evolution.acquiredSkills}</span>
                <span className="label">Навыков освоено</span>
              </div>
              <div>
                <span className="value">{evolution.economy.researchPoints}</span>
                <span className="label">Очки исследования</span>
              </div>
              <div>
                <span className="value">{evolution.economy.developmentPoints}</span>
                <span className="label">Очки развития</span>
              </div>
            </div>

            <div className="evolution-xp">
              <div className="evolution-xp__labels">
                <span>Опыт</span>
                <span className="mono">
                  {evolution.economy.xp} / {evolution.economy.xp + evolution.economy.xpToNext}
                </span>
              </div>
              <div className="evolution-xp__track">
                <div
                  className="evolution-xp__fill"
                  style={{
                    width: `${
                      (evolution.economy.xp /
                        (evolution.economy.xp + evolution.economy.xpToNext)) *
                      100
                    }%`,
                  }}
                />
              </div>
              <p className="note">
                Опыт начисляется только за подтверждённые результаты: освоенные
                навыки, принятые эксперименты и накопленные наблюдения. До
                уровня {evolution.economy.level + 1} осталось{" "}
                {evolution.economy.xpToNext} очков опыта.
              </p>
            </div>

            {evolution.dimensions.length > 0 && (
              <div className="evolution-dimensions">
                <h4>Сильные стороны</h4>
                <div className="table-scroll">
                  <table className="table">
                    <thead>
                      <tr>
                        <th>Направление</th>
                        <th>Оценка</th>
                        <th>Попыток</th>
                      </tr>
                    </thead>
                    <tbody>
                      {evolution.dimensions.map((dim) => (
                        <tr key={dim.dimension}>
                          <td>{dim.dimension}</td>
                          <td>
                            {dim.value === null
                              ? "нет данных"
                              : `${Math.round(dim.value * 100)}%`}
                          </td>
                          <td>{dim.trials}</td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              </div>
            )}

            {evolution.quests.length > 0 && (
              <div className="evolution-quests">
                <h4>Квесты</h4>
                <ul className="plain-list">
                  {evolution.quests.map((quest) => (
                    <li key={quest.id}>
                      <strong>{quest.goal}</strong>{" "}
                      <span className={`tag tag--${quest.status}`}>{humanStatus(quest.status)}</span>
                      {quest.missingSkills.length > 0 && (
                        <span className="note">
                          {" "}— не хватает: {quest.missingSkills.join(", ")}
                        </span>
                      )}
                    </li>
                  ))}
                </ul>
              </div>
            )}

            {evolution.skills.length > 0 && (
              <div className="evolution-skills">
                <h4>Навыки</h4>
                <div className="table-scroll">
                  <table className="table">
                    <thead>
                      <tr>
                        <th>Навык</th>
                        <th>Освоение</th>
                        <th>Успешно / всего</th>
                      </tr>
                    </thead>
                    <tbody>
                      {evolution.skills.map((skill) => (
                        <tr key={skill.id}>
                          <td>{skill.id}</td>
                          <td>{masteryLabel(skill.mastery)}</td>
                          <td>
                            {skill.successfulTrials}/{skill.totalTrials}
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              </div>
            )}
          </>
        ) : (
          <p className="note">
            Данные развития пока недоступны: заполняются по мере исполнения задач
            и экспериментов.
          </p>
        )}
      </Panel>

      <Panel
        title="Автономное обучение"
        icon={<GraduationCap size={16} />}
        aside={<StatusPill status={learningStatus} compact />}
      >
        <div className="learning-lead">
          <div className="learning-lead__icon">
            <GraduationCap size={26} />
          </div>
          <div>
            <h3>Обучение на опыте и источниках</h3>
            <p>
              Ядро накапливает опыт из выполненных действий, индексирует
              локальные источники и подтягивает релевантные фрагменты в диалог
              (RAG). Ниже — что уже работает.
            </p>
          </div>
        </div>

        <ul className="learning-checks">
          <li>
            <span className="learning-checks__mark learning-checks__mark--ok">
              <Check size={13} />
            </span>
            <span>Источники обучения</span>
            <strong>реестр + индексация</strong>
          </li>
          <li>
            <span className="learning-checks__mark learning-checks__mark--ok">
              <Check size={13} />
            </span>
            <span>Поиск по источникам</span>
            <strong>learning_search</strong>
          </li>
          <li>
            <span className="learning-checks__mark learning-checks__mark--ok">
              <Check size={13} />
            </span>
            <span>Подтягивание в диалог</span>
            <strong>RAG</strong>
          </li>
          <li>
            <span className="learning-checks__mark learning-checks__mark--ok">
              <Check size={13} />
            </span>
            <span>Обучение на опыте</span>
            <strong>learning_experience</strong>
          </li>
          <li>
            <span className="learning-checks__mark learning-checks__mark--ok">
              <Check size={13} />
            </span>
            <span>Планировщик простоя</span>
            <strong>learning_idle_maintenance</strong>
          </li>
        </ul>

        <div className="metrics-pair metrics-pair--big">
          <div>
            <span className="big">{skills === null ? "—" : skills.length}</span>
            <span className="muted">навыков</span>
          </div>
          <div>
            <span className="big">
              {experiments === null ? "—" : experiments.length}
            </span>
            <span className="muted">экспериментов</span>
          </div>
          <div>
            <span className="big">{datasetRecords}</span>
            <span className="muted">записей-кандидатов</span>
          </div>
          <div>
            <span className="big">
              {readyCount}/{checks.length}
            </span>
            <span className="muted">критериев готово</span>
          </div>
        </div>
      </Panel>

      <div className="page-grid learning-grid">
        <SourcesPanel onChanged={loadLearning} />
        <ExperiencePanel onChanged={loadLearning} />
        <KnowledgePanel />

        <Panel
          title="Кандидаты в данные"
          icon={<Database size={16} />}
          className="span-2"
          aside={
            <button
              className="button"
              onClick={exportDataset}
              disabled={exporting || readyTotal === 0}
              title={
                readyTotal === 0
                  ? "Нет готовых записей"
                  : `Скачать ${readyTotal} готовых записей`
              }
            >
              <Save size={13} /> {exporting ? "Готовлю файл…" : "Скачать записи"}
            </button>
          }
        >
          <div className="table-wrap">
            <table className="memory-table">
              <thead>
                <tr>
                  <th scope="col">Источник</th>
                  <th scope="col">Что даёт</th>
                  <th scope="col" className="memory-table__num">
                    Записей сейчас
                  </th>
                  <th scope="col">Для обучения</th>
                </tr>
              </thead>
              <tbody>
                {DATASET_SOURCES.map((source) => (
                  <tr key={source.domain}>
                    <td>
                      <strong>{source.title}</strong>
                    </td>
                    <td>
                      <span className="muted">{source.note}</span>
                    </td>
                    <td className="memory-table__num mono">
                      {counts.get(source.domain) ?? "—"}
                    </td>
                    <td>
                      {candidates === null ? (
                        <span className="muted">—</span>
                      ) : (
                        <span
                          className={
                            (candidateStats.get(source.domain)?.ready ?? 0) > 0
                              ? "domain-state"
                              : "domain-state domain-state--off"
                          }
                        >
                          {candidateStats.get(source.domain)?.ready ?? 0} из{" "}
                          {candidateStats.get(source.domain)?.total ?? 0}
                        </span>
                      )}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
          <p className="note">
            «Готово» считается по реальным записям: только факт от пользователя
            без признаков паролей, токенов и ключей. Неподтверждённые записи
            остаются кандидатами и в выборку не попадают.
          </p>
        </Panel>

        <Panel title="Этапы выполнения задачи" icon={<CircleDashed size={16} />}>
          <ol className="learning-stages">
            {STAGES.map((stage, index) => (
              <li key={stage.title}>
                <span className="learning-stages__index mono">
                  {String(index + 1).padStart(2, "0")}
                </span>
                <div>
                  <strong>{stage.title}</strong>
                  <span>{stage.note}</span>
                </div>
                <span className="learning-stages__state">
                  {index === 0 ? "в работе" : "не начато"}
                </span>
              </li>
            ))}
          </ol>
        </Panel>

      <Panel
          title="Навыки ядра"
          icon={<Sparkles size={16} />}
          aside={
            <button className="button" onClick={loadLearning}>
              <RefreshCw size={13} /> Обновить
            </button>
          }
      >
          {learningError ? (
            <p className="note">{learningError}</p>
          ) : skills === null ? (
            <p className="note">Загрузка навыков…</p>
          ) : skills.length === 0 ? (
            <p className="note">
              Навыков нет: черновик выводится, когда одна и та же
              последовательность инструментов повторится трижды, и до проверки
              человеком он не публикуется.
            </p>
          ) : (
            <ul className="learning-skills">
              {skills.map((skill) => (
                <li key={skill.id}>
                  <span className="mono">v{skill.version}</span>
                  <span>{skill.purpose}</span>
                  <span className="learning-skills__state">
                    {skill.status === "approved"
                      ? "одобрен"
                      : skill.publishable
                        ? "протестирован"
                        : skill.status === "disabled"
                          ? "отключён"
                          : "черновик"}
                  </span>
                  {skill.status === "draft" ? (
                    <button
                      className="button button--tiny"
                      disabled={busySkill !== null}
                      onClick={() => transitionSkill(skill.id, "test")}
                    >
                      Тест
                    </button>
                  ) : null}
                  {skill.status === "tested" ? (
                    <button
                      className="button button--tiny"
                      disabled={busySkill !== null}
                      onClick={() => transitionSkill(skill.id, "approve")}
                    >
                      Одобрить
                    </button>
                  ) : null}
                  {skill.status !== "disabled" ? (
                    <button
                      className="button button--tiny"
                      disabled={busySkill !== null}
                      onClick={() => transitionSkill(skill.id, "disable")}
                    >
                      Отключить
                    </button>
                  ) : null}
                  {skill.hasHistory ? (
                    <button
                      className="button button--tiny"
                      disabled={busySkill !== null}
                      onClick={() => rollbackSkill(skill.id)}
                      title="Вернуть предыдущую сохранённую версию"
                    >
                      Откатить
                    </button>
                  ) : null}
                </li>
              ))}
            </ul>
          )}
        </Panel>

        <Panel title="Проверка новых решений" icon={<ListChecks size={16} />}>
          {learningError ? (
            <p className="note">{learningError}</p>
          ) : experiments === null ? (
            <p className="note">Загрузка экспериментов…</p>
          ) : experiments.length === 0 ? (
            <p className="note">
              Экспериментов нет: изменение принимается только при выигрыше не
              меньше заданного порога.
            </p>
          ) : (
            <div className="table-wrap">
              <table className="memory-table">
                <thead>
                  <tr>
                    <th scope="col">Гипотеза</th>
                    <th scope="col" className="memory-table__num">
                      Выигрыш
                    </th>
                    <th scope="col">Решение</th>
                  </tr>
                </thead>
                <tbody>
                  {experiments.map((experiment) => (
                    <tr key={experiment.id}>
                      <td>
                        <strong>{experiment.hypothesis}</strong>
                        <span className="muted">
                          {" "}
                          · {experiment.metric}
                        </span>
                      </td>
                      <td className="memory-table__num mono">
                        {experiment.gain.toFixed(2)}
                      </td>
                      <td>
                        {experiment.decision === "accepted"
                          ? "принят"
                          : experiment.decision === "rejected"
                            ? "отклонён"
                            : "не оценён"}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </Panel>

        <Panel title="Правила и оценка" icon={<ListChecks size={16} />}>
          {learningError ? (
            <p className="note">{learningError}</p>
          ) : rules === null ? (
            <p className="note">Загрузка правил…</p>
          ) : rules.length === 0 ? (
            <p className="note">
              Правил нет: адаптивные правила появляются из исправлений
              пользователя.
            </p>
          ) : (
            <div className="table-wrap">
              <table className="memory-table">
                <thead>
                  <tr>
                    <th scope="col">Правило</th>
                    <th scope="col">Область</th>
                    <th scope="col" className="memory-table__num">
                      Версий
                    </th>
                    <th scope="col">Активная</th>
                    <th scope="col" />
                  </tr>
                </thead>
                <tbody>
                  {rules.map((rule) => (
                    <tr key={rule.name}>
                      <td>
                        <strong>{rule.name}</strong>
                      </td>
                      <td className="mono">{rule.scope}</td>
                      <td className="memory-table__num mono">{rule.versions}</td>
                      <td className="mono">{rule.activeVersion ?? "—"}</td>
                      <td>
                        <button
                          className="button button--tiny"
                          disabled={
                            rule.activeVersion === null || evaluating !== null
                          }
                          onClick={() => evaluateRule(rule.name)}
                          title="Оценить на исправлениях пользователя; при ухудшении — откат"
                        >
                          {evaluating === rule.name ? "Оценка…" : "Оценить"}
                        </button>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
          {ruleOutcome ? (
            <p className="note">
              Последняя оценка: точность{" "}
              {Math.round(ruleOutcome.accuracy * 100)} % (
              {ruleOutcome.correct} из {ruleOutcome.total});{" "}
              {ruleOutcome.rolledBack
                ? `откат выполнен, активна версия ${ruleOutcome.activeVersion}`
                : "откат не потребовался"}
              ; эксперимент записан.
            </p>
          ) : null}
        </Panel>

        <Panel title="Что нужно для обучения" icon={<ListChecks size={16} />}>
          <ul className="learning-checks">
            {checks.map((check) => (
              <li key={check.title}>
                <span
                  className={
                    check.ready
                      ? "learning-checks__mark learning-checks__mark--ok"
                      : "learning-checks__mark"
                  }
                >
                  {check.ready ? <Check size={13} /> : <X size={13} />}
                </span>
                <span>{check.title}</span>
                <strong>{check.note}</strong>
              </li>
            ))}
          </ul>
          <p className="note">
            Обучение не стартует, пока все четыре критерия не станут ready.
          </p>
        </Panel>

        <Panel title="История обучения" icon={<Lock size={16} />} className="span-2">
          <div className="empty empty--page">
            <Lock size={24} />
            <strong>Журнал экспериментального цикла ещё не ведётся</strong>
            <span>
              Замкнутый цикл «гипотеза → кандидат → оценка → приёмка» ещё не
              подключён. Опыт и источники уже накапливаются и показаны выше.
            </span>
          </div>
          <p className="note">
            Состояние контура: {statusLabel(learningStatus)}.
          </p>
        </Panel>
      </div>
    </div>
  );
}

function masteryLabel(value: string): string {
  switch (value) {
    case "unseen": return "Ещё не пробовала";
    case "attempted": return "Пробует";
    case "novice": return "Начинает осваивать";
    case "practiced": return "Практикует";
    case "proficient": return "Освоила";
    default: return value;
  }
}

function humanStatus(value: string): string {
  switch (value.toLowerCase()) {
    case "active": return "В работе";
    case "completed": return "Завершено";
    case "pending": return "Ожидает";
    case "accepted": return "Принято";
    case "rejected": return "Отклонено";
    case "passed": return "Пройдено";
    case "failed": return "Не удалось";
    default: return value;
  }
}

/** Реестр источников автономного обучения: происхождение и статус обработки. */
function SourcesPanel({ onChanged }: { onChanged: () => void }) {
  const [sources, setSources] = useState<LearningSource[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [draft, setDraft] = useState({
    uri: "",
    kind: "local_file",
    title: "",
    license: "",
    trust: "fact" as LearningSource["trust"],
  });
  const [searchQuery, setSearchQuery] = useState("");
  const [searchResults, setSearchResults] = useState<LearningChunk[] | null>(null);
  const [searchBusy, setSearchBusy] = useState(false);

  const runSearch = async (event: FormEvent) => {
    event.preventDefault();
    const q = searchQuery.trim();
    if (!q) {
      return;
    }
    if (!hasCore()) {
      setError("Оболочка Electron не запущена: поиск по источникам недоступен.");
      return;
    }
    setSearchBusy(true);
    setError(null);
    try {
      setSearchResults(await bridge.learningSearch(q));
    } catch (cause) {
      setError(messageOf(cause));
    } finally {
      setSearchBusy(false);
    }
  };

  const load = useCallback(() => {
    if (!hasCore()) {
      setError("Оболочка Electron не запущена: реестр источников недоступен.");
      return;
    }
    setBusy(true);
    setError(null);
    bridge
      .learningSources()
      .then(setSources)
      .catch((cause) => setError(messageOf(cause)))
      .finally(() => setBusy(false));
  }, []);

  useEffect(() => {
    load();
  }, [load]);

  const addSource = async (event: FormEvent) => {
    event.preventDefault();
    if (!draft.uri.trim()) {
      setError("Укажите URI источника.");
      return;
    }
    setBusy(true);
    setError(null);
    try {
      await bridge.learningSourceAdd(draft);
      setDraft({ uri: "", kind: draft.kind, title: "", license: "", trust: draft.trust });
      await load();
      onChanged();
    } catch (cause) {
      setError(messageOf(cause));
    } finally {
      setBusy(false);
    }
  };

  const removeSource = async (id: number) => {
    if (!window.confirm("Удалить источник из реестра? Данные памяти не изменяются.")) {
      return;
    }
    setBusy(true);
    setError(null);
    try {
      await bridge.learningSourceRemove(id);
      await load();
      onChanged();
    } catch (cause) {
      setError(messageOf(cause));
    } finally {
      setBusy(false);
    }
  };

  const setStatus = async (id: number, status: string) => {
    setBusy(true);
    setError(null);
    try {
      await bridge.learningSourceSetStatus(id, status);
      await load();
      onChanged();
    } catch (cause) {
      setError(messageOf(cause));
    } finally {
      setBusy(false);
    }
  };

  const indexSource = async (id: number) => {
    setBusy(true);
    setError(null);
    try {
      await bridge.learningIndexSource(id);
      await load();
      onChanged();
    } catch (cause) {
      setError(messageOf(cause));
      // Ошибка фиксируется в статусе источника — перечитываем его.
      await load();
    } finally {
      setBusy(false);
    }
  };

  return (
    <Panel
      title="Материалы для обучения"
      icon={<Database size={16} />}
      className="span-2"
      aside={
        sources ? (
          <span className="tag">{sources.length}</span>
        ) : (
          <StatusPill status="initializing" compact />
        )
      }
    >
      {error ? (
        <div className="notice notice--error" role="alert">
          {error}
        </div>
      ) : null}

      <form className="source-form" onSubmit={(event) => void addSource(event)}>
        <label>
          Адрес или путь к материалу
          <input
            type="text"
            value={draft.uri}
            placeholder="C:/docs/guide.md"
            onChange={(event) => setDraft({ ...draft, uri: event.target.value })}
          />
        </label>
        <label>
          Тип
          <select
            value={draft.kind}
            onChange={(event) => setDraft({ ...draft, kind: event.target.value })}
          >
            <option value="local_file">Локальный файл</option>
            <option value="web">Веб-страница</option>
            <option value="code_repo">Репозиторий кода</option>
            <option value="api">API</option>
            <option value="dataset">Датасет</option>
          </select>
        </label>
        <label>
          Название
          <input
            type="text"
            value={draft.title}
            placeholder="Руководство"
            onChange={(event) => setDraft({ ...draft, title: event.target.value })}
          />
        </label>
        <label>
          Лицензия
          <input
            type="text"
            value={draft.license}
            placeholder="CC BY, MIT, …"
            onChange={(event) => setDraft({ ...draft, license: event.target.value })}
          />
        </label>
        <label>
          Доверие
          <select
            value={draft.trust}
            onChange={(event) =>
              setDraft({
                ...draft,
                trust: event.target.value as LearningSource["trust"],
              })
            }
          >
            <option value="fact">Факт</option>
            <option value="hypothesis">Гипотеза</option>
            <option value="inference">Вывод</option>
          </select>
        </label>
        <button type="submit" className="button button--primary" disabled={busy}>
          <Plus size={13} /> Добавить
        </button>
      </form>

      <p className="note">
        Реестр хранит происхождение и статус. Индексация запускается вручную,
        читает только локальный UTF-8 файл и сохраняет фрагменты в памяти; сеть,
        планировщик простоя и обучение не подключены. Доверие «факт» —
        единственное, что допускается в обучающие примеры.
      </p>

      {sources === null ? (
        <p className="note">Читаю реестр…</p>
      ) : sources.length === 0 ? (
        <div className="empty">
          <Database size={22} />
          <strong>Источники не добавлены</strong>
          <span>Реестр пуст: обучению пока не из чего строить выборку.</span>
        </div>
      ) : (
        <div className="table-wrap">
          <table className="memory-table">
            <thead>
              <tr>
                <th scope="col">Источник</th>
                <th scope="col">Тип</th>
                <th scope="col">Доверие</th>
                <th scope="col">Статус</th>
                <th scope="col" className="memory-table__num">
                  Фрагменты
                </th>
                <th scope="col" />
              </tr>
            </thead>
            <tbody>
              {sources.map((source) => (
                <tr key={source.id}>
                  <td>
                    <strong>{source.title || source.kind}</strong>
                    <span className="muted mono">{source.uri}</span>
                    {source.license ? (
                      <span className="muted"> · {source.license}</span>
                    ) : null}
                  </td>
                  <td className="mono">{source.kind}</td>
                  <td>{TRUST_LABEL[source.trust] ?? source.trust}</td>
                  <td className="mono">{source.status}</td>
                  <td className="memory-table__num mono">{source.chunks}</td>
                  <td>
                    <div className="row">
                      {source.status !== "indexed" ? (
                        <button
                          type="button"
                          className="button button--tiny"
                          disabled={busy || source.kind !== "local_file"}
                          title={
                            source.kind === "local_file"
                              ? "Прочитать локальный файл и сохранить фрагменты"
                              : "Пока индексируются только локальные файлы"
                          }
                          onClick={() => void indexSource(source.id)}
                        >
                          Индексировать
                        </button>
                      ) : (
                        <button
                          type="button"
                          className="button button--tiny"
                          disabled={busy}
                          onClick={() => void setStatus(source.id, "registered")}
                        >
                          Сброс
                        </button>
                      )}
                      <button
                        type="button"
                        className="button button--tiny"
                        disabled={busy}
                        onClick={() => void removeSource(source.id)}
                        aria-label={`Удалить ${source.uri}`}
                      >
                        <Trash2 size={12} />
                      </button>
                    </div>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
      <form className="source-search" onSubmit={(event) => void runSearch(event)}>
        <input
          type="text"
          placeholder="Поиск по проиндексированным источникам…"
          value={searchQuery}
          onChange={(event) => setSearchQuery(event.target.value)}
        />
        <button
          type="submit"
          className="button button--primary"
          disabled={searchBusy || !searchQuery.trim()}
        >
          <Search size={13} /> {searchBusy ? "Поиск…" : "Найти"}
        </button>
      </form>
      {searchResults !== null ? (
        searchResults.length === 0 ? (
          <p className="note">Ничего не найдено по запросу «{searchQuery.trim()}».</p>
        ) : (
          <ul className="chunk-results">
            {searchResults.map((chunk) => (
              <li key={`${chunk.sourceId}-${chunk.ordinal}`}>
                <span className="mono muted">
                  источник #{chunk.sourceId} · фрагмент #{chunk.ordinal + 1}
                </span>
                <p>{chunk.text}</p>
              </li>
            ))}
          </ul>
        )
      ) : null}
    </Panel>
  );
}

const TRUST_LABEL: Record<LearningSource["trust"], string> = {
  fact: "Факт",
  hypothesis: "Гипотеза",
  inference: "Вывод",
};

/** Обучение на опыте: повторяющиеся паттерны и статистика. */
function ExperiencePanel({ onChanged }: { onChanged?: () => void }) {
  const [data, setData] = useState<ExperienceSummary | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);

  const load = useCallback(() => {
    if (!hasCore()) {
      setError("Оболочка Electron не запущена: опыт недоступен.");
      return;
    }
    bridge
      .learningExperience(20)
      .then(setData)
      .catch((cause) => setError(messageOf(cause)));
  }, []);

  useEffect(() => {
    load();
  }, [load]);

  const runMaintenance = async () => {
    if (!hasCore()) {
      return;
    }
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      const result = await bridge.learningIdleMaintenance();
      // Навыки — тоже результат прохода, а не только паттерны: черновик
      // выводится здесь же, и человек должен увидеть его сразу, а не искать
      // обновление в другой панели.
      const derived =
        result.derivedSkills > 0 ? ` Выведено навыков: ${result.derivedSkills}.` : "";
      setNotice(`Записано паттернов: ${result.writtenPatterns}.${derived}`);
      setData(await bridge.learningExperience(20));
      if (result.derivedSkills > 0) {
        onChanged?.();
      }
    } catch (cause) {
      setError(messageOf(cause));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Panel title="Опыт" icon={<Brain size={16} />}>
      {error ? <p className="note">{error}</p> : null}
      {data ? (
        <>
          <ul className="facts">
            <li>
              <span>Паттернов</span>
              <strong>{data.stats.totalPatterns}</strong>
            </li>
            <li>
              <span>Наблюдений</span>
              <strong>{data.stats.totalObservations}</strong>
            </li>
          </ul>
          {data.patterns.length === 0 ? (
            <p className="note">
              Опыт ещё не накоплен: повторяющиеся действия появятся здесь.
            </p>
          ) : (
            <ul className="chunk-results">
              {data.patterns.map((pattern) => (
                <li key={`${pattern.kind}-${pattern.key}`}>
                  <span className="mono muted">
                    {pattern.kind} · ×{pattern.count}
                  </span>
                  <p>{pattern.summary}</p>
                </li>
              ))}
            </ul>
          )}
          <div className="permission-log__actions">
            <button
              type="button"
              className="button"
              disabled={busy}
              onClick={() => void runMaintenance()}
            >
              <RefreshCw size={13} />{" "}
              {busy ? "Анализ…" : "Анализировать историю"}
            </button>
            {notice ? <span className="note">{notice}</span> : null}
          </div>
        </>
      ) : !error ? (
        <p className="note">Читаю опыт…</p>
      ) : null}
    </Panel>
  );
}

/**
 * Граф знаний: узлы из выполненных действий и связи «одно шло следом».
 *
 * Уровень добычи показывается рядом с весом: связь, выведенная догадкой, не
 * должна выглядеть так же, как увиденная в данных.
 */
function KnowledgePanel() {
  const [graph, setGraph] = useState<KnowledgeGraphView | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [path, setPath] = useState<KnowledgePath | null>(null);
  const [pathBusy, setPathBusy] = useState(false);
  const [subject, setSubject] = useState("");
  const [predicate, setPredicate] = useState("");
  const [factResult, setFactResult] = useState<PersonalFactQuery | null>(null);
  const [factBusy, setFactBusy] = useState(false);
  const [draft, setDraft] = useState({ subject: "", predicate: "", object: "", objectIsEntity: false });
  const [saveBusy, setSaveBusy] = useState(false);
  const [factNotice, setFactNotice] = useState<string | null>(null);
  const [factAliases, setFactAliases] = useState<{ canonicalName: string; alias: string }>({ canonicalName: "", alias: "" });
  const [factCoverage, setFactCoverage] = useState<{ webSources: number; sourcesWithoutEntities: number; emptyRatio: number; tier2Recommended: boolean; note: string } | null>(null);
  const [factReindex, setFactReindex] = useState<{ indexed: number; skipped: number; note: string } | null>(null);

  useEffect(() => {
    if (!hasCore()) {
      setError("Оболочка Electron не запущена: граф знаний недоступен.");
      return;
    }
    bridge
      .knowledgeGraph(30)
      .then(setGraph)
      .catch((cause) => setError(messageOf(cause)));
  }, []);

  const trace = async (from: string, to: string) => {
    setPathBusy(true);
    setPath(null);
    try {
      setPath(await bridge.knowledgePath(from, to, 3));
    } catch (cause) {
      setError(messageOf(cause));
    } finally {
      setPathBusy(false);
    }
  };

  const nameOf = (id: string) =>
    graph?.entities.find((entity) => entity.id === id)?.name ?? id;

  const queryFacts = async (event: FormEvent) => {
    event.preventDefault();
    if (!subject.trim()) return;
    setFactBusy(true);
    setFactNotice(null);
    try {
      setFactResult(await bridge.memoryGraphQuery(subject.trim(), predicate.trim() || undefined, 3));
    } catch (cause) {
      setError(messageOf(cause));
    } finally {
      setFactBusy(false);
    }
  };

  const saveFact = async (event: FormEvent) => {
    event.preventDefault();
    if (!draft.subject.trim() || !draft.predicate.trim() || !draft.object.trim()) return;
    setSaveBusy(true);
    setFactNotice(null);
    try {
      const saved = await bridge.memoryGraphRemember(
        draft.subject.trim(), draft.predicate.trim(), draft.object.trim(), draft.objectIsEntity,
      );
      setFactNotice(`Факт сохранён; источник: запись памяти #${saved.source.entryId}.`);
      setSubject(draft.subject.trim());
      setDraft({ subject: "", predicate: "", object: "", objectIsEntity: false });
      setFactResult(await bridge.memoryGraphQuery(draft.subject.trim(), undefined, 3));
      setFactCoverage(await bridge.memoryGraphCoverage());
    } catch (cause) {
      setError(messageOf(cause));
    } finally {
      setSaveBusy(false);
    }
  };

  return (
    <Panel title="Граф инструментов и знаний" icon={<Network size={16} />}>
      {error ? <p className="note">{error}</p> : null}
      {graph ? (
        <>
          <ul className="facts">
            <li>
              <span>Сущностей</span>
              <strong>{graph.entities.length}</strong>
            </li>
            <li>
              <span>Связей</span>
              <strong>{graph.relations.length}</strong>
            </li>
          </ul>
          {graph.entities.length === 0 ? (
            <p className="note">
              Граф пуст: узлы появляются из выполненных действий, а действий
              ещё не было.
            </p>
          ) : (
            <>
              <ul className="chunk-results">
                {graph.entities.slice(0, 8).map((entity) => (
                  <li key={entity.id}>
                    <span className="mono muted">
                      {entity.kind} · упомянут {entity.mentions}×
                    </span>
                    <p>{entity.name}</p>
                  </li>
                ))}
              </ul>
              {graph.relations.length > 0 ? (
                <ul className="learning-skills">
                  {graph.relations.slice(0, 8).map((relation) => (
                    <li key={`${relation.from}-${relation.to}-${relation.kind}`}>
                      <span className="mono">
                        {nameOf(relation.from)} → {nameOf(relation.to)}
                      </span>
                      <span className="learning-skills__state">
                        ×{relation.weight} · {relation.tier}
                      </span>
                      <button
                        type="button"
                        className="button button--tiny"
                        disabled={pathBusy}
                        onClick={() => void trace(relation.from, relation.to)}
                        title="Показать путь между этими сущностями"
                      >
                        Путь
                      </button>
                    </li>
                  ))}
                </ul>
              ) : null}
            </>
          )}
          {path ? (
            <p className="note">
              {path.found
                ? `Путь (до ${path.depth} шагов): ${path.path.map(nameOf).join(" → ")}`
                : `За ${path.depth} шага не связано; соседи начала: ${
                    path.neighbours.map((hop) => nameOf(hop.entity)).join(", ") || "нет"
                  }`}
            </p>
          ) : null}
        </>
      ) : !error ? (
        <p className="note">Читаю граф…</p>
      ) : null}
      {factResult?.facts.length ? <p className="note">Найдено фактов: {factResult.facts.length}; глубина ответа ограничена тремя переходами.</p> : null}
      <hr />
      <h4>Личные факты</h4>
      <p className="note">
        Записываются только явно введённые факты. Поиск по графу ограничен тремя переходами;
        если граф не знает ответ — показываются совпадения из локальной памяти.
      </p>
      <form className="knowledge__form personal-fact-form" onSubmit={(event) => void saveFact(event)}>
        <input aria-label="Сущность" placeholder="Сущность, например Иван" value={draft.subject}
          onChange={(event) => setDraft((value) => ({ ...value, subject: event.target.value }))} />
        <input aria-label="Отношение" placeholder="Отношение, например работает_в" value={draft.predicate}
          onChange={(event) => setDraft((value) => ({ ...value, predicate: event.target.value }))} />
        <input aria-label="Значение факта" placeholder="Значение, например Яндекс" value={draft.object}
          onChange={(event) => setDraft((value) => ({ ...value, object: event.target.value }))} />
        <label className="memory-check"><input type="checkbox" checked={draft.objectIsEntity} onChange={(event) => setDraft((value) => ({ ...value, objectIsEntity: event.target.checked }))} />Объект — сущность для связанного запроса</label>
        <button type="submit" className="button" disabled={saveBusy || !draft.subject.trim() || !draft.predicate.trim() || !draft.object.trim()}>
          <Save size={13} /> {saveBusy ? "Сохраняю…" : "Запомнить явно"}
        </button>
      </form>
      <form className="knowledge__form knowledge-alias-form" onSubmit={(event) => {
        event.preventDefault();
        void bridge.memoryGraphAlias(factAliases.canonicalName, factAliases.alias)
          .then(() => setFactNotice("Алиас добавлен к существующей сущности."))
          .catch((cause) => setError(messageOf(cause)));
      }}>
        <input aria-label="Каноническое имя сущности" placeholder="Каноническое имя" value={factAliases.canonicalName} onChange={(event) => setFactAliases((current) => ({ ...current, canonicalName: event.target.value }))} />
        <input aria-label="Алиас сущности" placeholder="Алиас или падежная форма" value={factAliases.alias} onChange={(event) => setFactAliases((current) => ({ ...current, alias: event.target.value }))} />
        <button className="button" type="submit" disabled={!factAliases.canonicalName.trim() || !factAliases.alias.trim()}>Добавить алиас</button>
        <button className="button" type="button" onClick={() => void bridge.memoryGraphReindex().then(setFactReindex).catch((cause) => setError(messageOf(cause)))}>Переиндексировать явные факты</button>
        <button className="button" type="button" onClick={() => void bridge.memoryGraphCoverage().then(setFactCoverage).catch((cause) => setError(messageOf(cause)))}>Покрытие</button>
      </form>
      {factReindex ? <p className="note" role="status">Индексировано {factReindex.indexed}, без изменений {factReindex.skipped}. {factReindex.note}</p> : null}
      {factCoverage ? <p className="note">Покрытие knowledge_feed: источников {factCoverage.webSources}; пустых {factCoverage.sourcesWithoutEntities} ({Math.round(factCoverage.emptyRatio * 100)}%). {factCoverage.tier2Recommended ? "Нужна отдельная оценка извлечения Tier 2." : "Tier 2 не рекомендован по текущей метрике."}</p> : null}
      <form className="knowledge__form fact-query-form" onSubmit={(event) => void queryFacts(event)}>
        <input aria-label="Искать факты об" placeholder="Спросить о ком/чём" value={subject}
          onChange={(event) => setSubject(event.target.value)} />
        <input aria-label="Фильтр отношения" placeholder="Отношение (необязательно)" value={predicate}
          onChange={(event) => setPredicate(event.target.value)} />
        <button type="submit" className="button" disabled={factBusy || !subject.trim()}>
          <Search size={13} /> {factBusy ? "Ищу…" : "Найти факты"}
        </button>
      </form>
      {factNotice ? <p className="note" role="status">{factNotice}</p> : null}
      {factResult ? (
      factResult.facts.length > 0 ? (
          <ul className="chunk-results">
            {factResult.facts.map((fact) => (
              <li key={fact.id}>
                <span className="mono muted">{fact.provenance} · уверенность {Math.round(fact.confidence * 100)}%</span>
                <p>{fact.subject} — {fact.predicate} → {fact.objectEntity ?? fact.objectValue}</p>
                <span className="note">
                  Источник: {fact.sourceEntryId ? `запись #${fact.sourceEntryId} (${fact.sourceDomain}/${fact.sourceKey})` : "не привязан"}
                </span>
                <button type="button" className="button button--tiny" onClick={() => {
                  if (!window.confirm("Удалить этот факт из графа? Исходная запись памяти останется.")) return;
                  void bridge.memoryGraphForget(fact.id)
                    .then(() => bridge.memoryGraphQuery(subject.trim(), predicate.trim() || undefined, 3))
                    .then(setFactResult)
                    .catch((cause) => setError(messageOf(cause)));
                }}>Удалить факт</button>
              </li>
            ))}
          </ul>
        ) : factResult.fallback.length > 0 ? (
          <ul className="chunk-results">
            {factResult.fallback.map((entry) => (
              <li key={entry.id}>
                <span className="mono muted">Локальный поиск · {entry.category}/{entry.key}</span>
                <p>{entry.value}</p>
                <span className="note">Источник: {entry.source}</span>
              </li>
            ))}
          </ul>
        ) : <p className="note">В графе и локальной памяти совпадений нет. IXI не стала придумывать ответ.</p>
      ) : null}
    </Panel>
  );
}

/** МиБ: ядро отдаёт память в МиБ, а `formatBytes` ждёт байты. */
const MIB = 1024 * 1024;

/** Состояние лизы VRAM человеческим языком. */
function vramStateLabel(state: LeaseState): string {
  switch (state) {
    case "cold":
      return "не загружена";
    case "warming":
      return "загружается";
    case "loaded":
      return "загружена";
  }
}

/** Имя держателя VRAM без служебного префикса. */
function leaseOwnerLabel(owner: string): string {
  if (owner.startsWith("llm:")) {
    return `модель ${owner.slice("llm:".length)}`;
  }
  if (owner === "tts:qwen3") {
    return "синтез речи";
  }
  return owner;
}

/** Панель «Целостность»: фактическое состояние файлов манифеста. */
function SentinelIntegrityPanel() {
  const [items, setItems] = useState<SentinelIntegrityEntry[] | null>(null);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(() => {
    if (!hasCore()) {
      setError("Оболочка Electron не запущена: целостность недоступна.");
      return;
    }
    bridge
      .sentinelIntegrity()
      .then((next) => {
        setItems(next);
        setError(null);
      })
      .catch((cause) => setError(messageOf(cause)));
  }, []);

  useEffect(() => {
    load();
  }, [load]);

  return (
    <Panel
      title="Целостность"
      icon={<Lock size={16} />}
      className="span-2"
      aside={
        <button className="button" onClick={load}>
          <RefreshCw size={13} /> Проверить
        </button>
      }
    >
      {error ? (
        <p className="note">{error}</p>
      ) : items === null ? (
        <p className="note">Проверка целостности…</p>
      ) : items.length === 0 ? (
        <p className="note">
          Манифест пуст: Sentinel неактивен или эталоны ещё не созданы.
        </p>
      ) : (
        <table className="sentinel-table">
          <thead>
            <tr>
              <th>Файл</th>
              <th>Состояние</th>
              <th>Фактический хеш</th>
            </tr>
          </thead>
          <tbody>
            {items.map((item) => (
              <tr key={item.path}>
                <td className="mono">{item.path}</td>
                <td>
                  {item.state === "ok"
                    ? "в порядке"
                    : item.state === "changed"
                      ? "изменён"
                      : "отсутствует"}
                </td>
                <td className="mono sentinel-table__payload">
                  {item.actualHash || "—"}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </Panel>
  );
}

/** Панель «Безопасность»: реальная политика риск → реакция. */
function SentinelPolicyPanel() {
  const [policy, setPolicy] = useState<SentinelPolicy | null>(null);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(() => {
    if (!hasCore()) {
      setError("Оболочка Electron не запущена: политика Sentinel недоступна.");
      return;
    }
    bridge
      .sentinelPolicy()
      .then((next) => {
        setPolicy(next);
        setError(null);
      })
      .catch((cause) => setError(messageOf(cause)));
  }, []);

  useEffect(() => {
    load();
  }, [load]);

  const riskLabel = (risk: SentinelPolicy["policy"][number]["risk"]) =>
    risk === "info" ? "наблюдение" : risk === "suspicious" ? "подозрение" : "высокий риск";

  return (
    <Panel
      title="Безопасность"
      icon={<ShieldCheck size={16} />}
      className="span-2"
      aside={<span className="tag mono">детекторов: {policy?.detectors ?? "—"}</span>}
    >
      {error ? (
        <p className="note">{error}</p>
      ) : policy === null ? (
        <p className="note">Загрузка политики…</p>
      ) : (
        <>
          <table className="sentinel-table">
            <thead>
              <tr>
                <th>Риск</th>
                <th>Уровень</th>
                <th>Действие</th>
              </tr>
            </thead>
            <tbody>
              {policy.policy.map((row) => (
                <tr key={row.risk}>
                  <td>{riskLabel(row.risk)}</td>
                  <td className="mono">{row.level}</td>
                  <td>{row.action}</td>
                </tr>
              ))}
            </tbody>
          </table>
          <p className="note">
            Политика применяется к обнаружениям Guard. Статус Defender читается
            отдельной панелью; события журнала Windows и ETW в Sentinel пока не
            поступают. Уровень 6 всегда требует подтверждения и не выполняется
            автоматически.
          </p>
        </>
      )}
    </Panel>
  );
}
