import {
  useCallback,
  useEffect,
  useState,
  type ChangeEvent,
  type FormEvent,
} from "react";
import {
  Brain,
  Copy,
  Database,
  Eraser,
  HardDrive,
  Layers,
  Plus,
  RefreshCw,
  Search,
  ShieldCheck,
  Trash2,
  Upload,
  BookOpen,
} from "lucide-react";
import { bridge } from "../lib/bridge";
import { formatBytes, statusLabel } from "../lib/format";
import type {
  MemoryDomain,
  MemoryDedupReport,
  MemoryEntry,
  MemoryImportReport,
  MemoryPruneReport,
  SystemState,
  Telemetry,
  WikiPage as WikiPageType,
} from "../lib/types";
import { Panel, StatusPill } from "../components/Panel";

const DOMAIN_LABELS: Record<
  string,
  { title: string; description: string }
> = {
  settings: {
    title: "Настройки",
    description: "Профиль, голос и параметры оболочки",
  },
  preferences: {
    title: "Предпочтения",
    description: "Выбор пользователя и привычные действия",
  },
  notes: {
    title: "Заметки",
    description: "Текстовые записи в памяти IXI",
  },
  rules: {
    title: "Правила",
    description: "Подтверждённые коррекции и запреты",
  },
  task_history: {
    title: "История задач",
    description: "Выполненные и отменённые задачи",
  },
  tool_results: {
    title: "Результаты инструментов",
    description: "Итоги вызовов через ToolBridge",
  },
  statistics: {
    title: "Статистика",
    description: "Агрегаты использования и повторений",
  },
};

const CATEGORY_LABELS: Record<string, string> = {
  preferences: "Предпочтения",
  projects: "Проекты",
  abbreviations: "Сокращения",
  rules: "Правила",
  apps: "Приложения",
  interaction: "Взаимодействие",
  experience: "Опыт",
};

const CATEGORY_OPTIONS = Object.entries(CATEGORY_LABELS);

function domainInfo(domain: MemoryDomain) {
  return (
    DOMAIN_LABELS[domain.domain] ?? {
      title: domain.domain,
      description: "Домен памяти без описания в оболочке",
    }
  );
}

function categoryLabel(category: string): string {
  return CATEGORY_LABELS[category] ?? category;
}

function truncateValue(text: string, max = 96): string {
  if (text.length <= max) {
    return text;
  }
  return `${text.slice(0, max - 1)}…`;
}

function formatWhen(value: number): string {
  if (!Number.isFinite(value) || value <= 0) {
    return "—";
  }
  return new Date(value).toLocaleString("ru-RU", {
    day: "2-digit",
    month: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
  });
}

interface MemoryFilters {
  query: string;
  category: string;
  includeDisabled: boolean;
  similar: boolean;
}

const INITIAL_FILTERS: MemoryFilters = {
  query: "",
  category: "",
  includeDisabled: false,
  similar: false,
};

export function MemoryPage({
  state,
  telemetry,
  onRefresh,
}: {
  state: SystemState | null;
  telemetry: Telemetry | null;
  onRefresh?: () => void;
}) {
  const memory = state?.memory;
  const rows = memory?.breakdown ?? [];
  const total = memory?.entries ?? 0;
  const active = rows.filter((row) => !row.disabled).length;

  const [filters, setFilters] = useState<MemoryFilters>(INITIAL_FILTERS);
  const [queryDraft, setQueryDraft] = useState("");
  const [categoryDraft, setCategoryDraft] = useState("");
  const [entries, setEntries] = useState<MemoryEntry[]>([]);
  const [loading, setLoading] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [draft, setDraft] = useState({
    category: "preferences",
    key: "",
    value: "",
  });
  const [editing, setEditing] = useState<{ id: number; value: string } | null>(null);
  const [retentionDays, setRetentionDays] = useState("90");
  const [pruneReport, setPruneReport] = useState<MemoryPruneReport | null>(null);
  const [dedupReport, setDedupReport] = useState<MemoryDedupReport | null>(null);
  const [dedupLoading, setDedupLoading] = useState(false);
  const [importJson, setImportJson] = useState("");
  const [importReplace, setImportReplace] = useState(false);
  const [replaceWord, setReplaceWord] = useState("");
  const [importReport, setImportReport] =
    useState<MemoryImportReport | null>(null);
  const [wikiPages, setWikiPages] = useState<WikiPageType[]>([]);
  const [wikiQuery, setWikiQuery] = useState("");
  const [wikiTitle, setWikiTitle] = useState("");
  const [wikiBody, setWikiBody] = useState("");
  const [wikiBusy, setWikiBusy] = useState(false);

  const loadWiki = useCallback(async (query = wikiQuery) => {
    try {
      setWikiPages(await bridge.memoryWikiSearch(query.trim(), 50));
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "Не удалось загрузить wiki");
    }
  }, [wikiQuery]);

  useEffect(() => {
    void loadWiki("");
  }, [loadWiki]);

  const saveWikiPage = async (event: FormEvent) => {
    event.preventDefault();
    setWikiBusy(true);
    try {
      await bridge.memoryWikiSave(wikiTitle, wikiBody);
      setWikiTitle("");
      setWikiBody("");
      setNotice("Wiki-страница сохранена локально с provenance.");
      await loadWiki("");
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "Не удалось сохранить страницу wiki");
    } finally {
      setWikiBusy(false);
    }
  };

  const loadEntries = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const data =
        filters.similar && filters.query.trim()
          ? (await bridge.memorySimilar(filters.query, 200))
              .map((hit) => hit.entry)
              .filter(
                (entry) => !filters.category || entry.category === filters.category,
              )
          : await bridge.memoryEntries({
              query: filters.query,
              category: filters.category,
              includeDisabled: filters.includeDisabled,
              limit: 200,
            });
      setEntries(data);
    } catch (cause) {
      setError(
        cause instanceof Error ? cause.message : "Не удалось прочитать память",
      );
    } finally {
      setLoading(false);
    }
  }, [filters]);

  useEffect(() => {
    void loadEntries();
  }, [loadEntries]);

  const submitSearch = (event: FormEvent) => {
    event.preventDefault();
    setNotice(null);
    setFilters({
      query: queryDraft.trim(),
      category: categoryDraft,
      includeDisabled: filters.includeDisabled,
      similar: filters.similar,
    });
  };

  const resetSearch = () => {
    setQueryDraft("");
    setCategoryDraft("");
    setNotice(null);
    setFilters(INITIAL_FILTERS);
  };

  const toggleIncludeDisabled = () => {
    setNotice(null);
    setFilters((current) => ({
      ...current,
      includeDisabled: !current.includeDisabled,
    }));
  };

  const toggleSimilar = () => {
    setNotice(null);
    setFilters((current) => ({
      ...current,
      similar: !current.similar,
    }));
  };

  const submitEntry = async (event: FormEvent) => {
    event.preventDefault();
    if (!draft.key.trim() || !draft.value.trim() || busy) {
      return;
    }
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      const saved = await bridge.memoryRemember(
        draft.category,
        draft.key.trim(),
        draft.value.trim(),
      );
      setDraft((current) => ({ ...current, key: "", value: "" }));
      setNotice(
        `Запись «${saved.key}» сохранена. Если она не подходит под фильтр, сбросьте поиск.`,
      );
      await loadEntries();
      onRefresh?.();
    } catch (cause) {
      setError(
        cause instanceof Error ? cause.message : "Не удалось сохранить запись",
      );
    } finally {
      setBusy(false);
    }
  };

  const forgetEntry = async (entry: MemoryEntry) => {
    if (
      !window.confirm(
        `Удалить запись «${entry.key}» из категории «${categoryLabel(entry.category)}»?`,
      )
    ) {
      return;
    }
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      const removed = await bridge.memoryForget(entry.id);
      if (removed) {
        setNotice(`Запись «${entry.key}» удалена.`);
        await loadEntries();
        onRefresh?.();
      } else {
        setError("Запись уже удалена или не найдена.");
      }
    } catch (cause) {
      setError(
        cause instanceof Error ? cause.message : "Не удалось удалить запись",
      );
    } finally {
      setBusy(false);
    }
  };

  const toggleEntry = async (entry: MemoryEntry) => {
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      const changed = await bridge.memorySetEntryDisabled(
        entry.id,
        !entry.disabled,
      );
      if (changed) {
        setNotice(
          `Запись «${entry.key}» ${entry.disabled ? "возвращена" : "скрыта"}.`,
        );
        await loadEntries();
        onRefresh?.();
      } else {
        setError("Запись не найдена.");
      }
    } catch (cause) {
      setError(
        cause instanceof Error ? cause.message : "Не удалось изменить запись",
      );
    } finally {
      setBusy(false);
    }
  };

  const saveEditedEntry = async () => {
    if (!editing || !editing.value.trim() || busy) return;
    setBusy(true);
    setError(null);
    try {
      await bridge.memoryEntryUpdate(editing.id, editing.value.trim());
      setEditing(null);
      setNotice("Запись изменена; версия сохранена в истории изменений.");
      await loadEntries();
      onRefresh?.();
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "Не удалось изменить запись");
    } finally { setBusy(false); }
  };

  const toggleDomain = async (domain: MemoryDomain) => {
    const info = domainInfo(domain);
    if (
      !domain.disabled &&
      !window.confirm(
        `Отключить домен «${info.title}»? Записи останутся, но новые писаться не будут.`,
      )
    ) {
      return;
    }
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      await bridge.memorySetDomain(domain.domain, domain.disabled);
      setNotice(
        `Домен «${info.title}» ${domain.disabled ? "включён" : "отключён"}.`,
      );
      onRefresh?.();
    } catch (cause) {
      setError(
        cause instanceof Error ? cause.message : "Не удалось изменить домен",
      );
    } finally {
      setBusy(false);
    }
  };

  const copyExport = async () => {
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      const json = await bridge.memoryExportJson();
      if (!navigator.clipboard) {
        throw new Error("Буфер обмена недоступен в этом окне");
      }
      await navigator.clipboard.writeText(json);
      setNotice("JSON памяти скопирован в буфер обмена.");
    } catch (cause) {
      setError(
        cause instanceof Error ? cause.message : "Не удалось экспортировать",
      );
    } finally {
      setBusy(false);
    }
  };

  const pruneOldRecords = async () => {
    const days = Number.parseInt(retentionDays, 10);
    if (!Number.isFinite(days) || days < 1 || days > 3650) {
      setError("Срок хранения должен быть от 1 до 3650 дней.");
      return;
    }
    if (
      !window.confirm(
        `Удалить исторические записи старше ${days} дней? Предпочтения, правила и заметки останутся; резервная копия будет создана.`,
      )
    ) {
      return;
    }
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      const report = await bridge.memoryPrune(days);
      setPruneReport(report);
      setNotice(
        `Очистка завершена: удалено ${
          report.taskHistory +
          report.toolResults +
          report.statistics +
          report.entryHistory
        } записей.`,
      );
      onRefresh?.();
    } catch (cause) {
      setError(
        cause instanceof Error ? cause.message : "Не удалось очистить память",
      );
    } finally {
      setBusy(false);
    }
  };

  const loadDuplicates = async () => {
    setDedupLoading(true);
    setError(null);
    try {
      const report = await bridge.memoryDuplicates();
      setDedupReport(report);
    } catch (cause) {
      setError(
        cause instanceof Error
          ? cause.message
          : "Не удалось построить отчёт о дубликатах",
      );
    } finally {
      setDedupLoading(false);
    }
  };

  const readImportFile = async (event: ChangeEvent<HTMLInputElement>) => {
    const file = event.target.files?.[0];
    event.target.value = "";
    if (!file) {
      return;
    }
    if (file.size > 8 * 1024 * 1024) {
      setError("Файл больше 8 МиБ: импорт отклонён.");
      return;
    }
    try {
      setImportJson(await file.text());
      setError(null);
      setNotice(`Файл «${file.name}» прочитан. Проверьте режим и подтвердите.`);
    } catch (cause) {
      setError(
        cause instanceof Error ? cause.message : "Не удалось прочитать файл",
      );
    }
  };

  const importMemory = async () => {
    if (!importJson.trim()) {
      setError("Вставьте JSON или выберите файл.");
      return;
    }
    if (importReplace && replaceWord.trim() !== "ЗАМЕНИТЬ") {
      setError("Для замены памяти введите слово ЗАМЕНИТЬ.");
      return;
    }
    if (
      !window.confirm(
        importReplace
          ? "Заменить всю память содержимым JSON? Текущие записи будут удалены; резервная копия будет создана."
          : "Импортировать JSON в режиме слияния? Совпадающие ключи обновятся; резервная копия будет создана.",
      )
    ) {
      return;
    }
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      const report = await bridge.memoryImportJson(
        importJson,
        importReplace,
        importReplace,
      );
      setImportReport(report);
      setImportJson("");
      setReplaceWord("");
      setImportReplace(false);
      const changed =
        report.settings +
        report.entries +
        report.notes +
        report.corrections +
        report.rules +
        report.taskHistory +
        report.stats;
      setNotice(
        `Импорт (${report.mode === "replace" ? "замена" : "слияние"}) применён: ${changed} объектов.`,
      );
      await loadEntries();
      onRefresh?.();
    } catch (cause) {
      setError(
        cause instanceof Error ? cause.message : "Не удалось импортировать память",
      );
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="stack">
      <Panel title="Личная wiki" icon={<BookOpen size={16} />}>
        <p className="note">Явные локальные документы, отдельные от извлечённых фактов памяти. Ссылки пишутся как [[slug]]; источники и обратные ссылки сохраняются. Удаление страницы не удаляет память или граф фактов.</p>
        <form className="knowledge__form" onSubmit={(event) => void saveWikiPage(event)}>
          <input aria-label="Заголовок wiki-страницы" value={wikiTitle} onChange={(event) => setWikiTitle(event.target.value)} placeholder="Заголовок страницы" />
          <textarea aria-label="Текст wiki-страницы" value={wikiBody} onChange={(event) => setWikiBody(event.target.value)} rows={4} placeholder="Текст, ссылки [[другая-страница]]" />
          <button className="button" type="submit" disabled={wikiBusy || !wikiTitle.trim() || !wikiBody.trim()}>{wikiBusy ? "Сохраняю…" : "Сохранить wiki-страницу"}</button>
        </form>
        <div className="memory-toolbar">
          <input aria-label="Поиск по wiki" value={wikiQuery} onChange={(event) => setWikiQuery(event.target.value)} placeholder="Поиск по заголовку и содержимому" />
          <button className="button button--tiny" type="button" onClick={() => void loadWiki()}><Search size={13} /> Найти</button>
          <button className="button button--tiny" type="button" onClick={() => { setWikiQuery(""); void loadWiki(""); }}>Все страницы</button>
        </div>
        {wikiPages.length === 0 ? <p className="muted">Страницы не найдены.</p> : wikiPages.map((page) => (
          <details className="learning-skills" key={page.slug}>
            <summary>{page.title} <span className="muted">· {page.slug} · источник: {page.source}</span></summary>
            <p className="note">{page.body}</p>
            <div className="muted">Ссылки: {page.links.length ? page.links.map((slug) => <button className="link" type="button" key={slug} onClick={() => { setWikiQuery(slug); void loadWiki(slug); }}>{slug}</button>) : "—"}</div>
            <div className="muted">Обратные ссылки: {page.backlinks.length ? page.backlinks.join(", ") : "—"}</div>
            <button className="button button--tiny" type="button" onClick={() => void bridge.memoryWikiDelete(page.slug).then(() => loadWiki()).catch((cause) => setError(cause instanceof Error ? cause.message : "Ошибка удаления"))}><Trash2 size={12} /> Удалить страницу</button>
          </details>
        ))}
      </Panel>
      <Panel
        title="Память IXI"
        icon={<Brain size={16} />}
        aside={<StatusPill status={memory?.status ?? "initializing"} compact />}
      >
          <div className="metrics-pair metrics-pair--big">
          <div>
            <span className="big">{memory?.entries ?? "—"}</span>
            <span className="muted">записей</span>
          </div>
          <div>
            <span className="big">{memory?.domains ?? "—"}</span>
              <span className="muted">разделов памяти</span>
          </div>
          <div>
            <span className="big">{formatBytes(memory?.sizeBytes)}</span>
              <span className="muted">занято на диске</span>
          </div>
          <div>
            <span className="big">
              {memory ? `${active}/${rows.length || 0}` : "—"}
            </span>
              <span className="muted">включённых разделов</span>
          </div>
        </div>
        <p className="note">
          {memory?.note ?? "Память ещё не ответила: оболочка не подменяет её данные."}
        </p>
      </Panel>

      <Panel
        title="Какие данные сохранены"
        icon={<Database size={16} />}
        aside={<span className="tag">Состав памяти</span>}
      >
        {rows.length > 0 ? (
          <div className="table-wrap">
            <table className="memory-table">
              <thead>
                <tr>
                  <th scope="col">Раздел</th>
                  <th scope="col" className="memory-table__num">
                    Записей
                  </th>
                  <th scope="col">Доля</th>
                  <th scope="col">Состояние</th>
                  <th scope="col">Управление</th>
                </tr>
              </thead>
              <tbody>
                {rows.map((row) => {
                  const info = domainInfo(row);
                  const share = total > 0 ? row.count / total : 0;
                  return (
                    <tr key={row.domain}>
                      <td>
                        <div className="memory-domain">
                          <strong>{info.title}</strong>
                          <span>{info.description}</span>
                        </div>
                      </td>
                      <td className="memory-table__num mono">{row.count}</td>
                      <td>
                        <div className="memory-share">
                          <span className="memory-share__bar" aria-hidden="true">
                            <span style={{ width: `${share * 100}%` }} />
                          </span>
                          <span className="mono">
                            {total > 0 ? `${Math.round(share * 100)} %` : "—"}
                          </span>
                        </div>
                      </td>
                      <td>
                        <span
                          className={
                            row.disabled
                              ? "domain-state domain-state--off"
                              : "domain-state"
                          }
                        >
                          {row.disabled ? "отключён" : "активен"}
                        </span>
                      </td>
                      <td>
                        {row.domain === "settings" ? (
                          <span className="muted">системный</span>
                        ) : (
                          <button
                            type="button"
                            className="link"
                            disabled={busy}
                            onClick={() => void toggleDomain(row)}
                          >
                            {row.disabled ? "включить" : "отключить"}
                          </button>
                        )}
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        ) : (
          <div className="empty empty--page">
            <Database size={26} />
              <strong>Не удалось загрузить разделы памяти</strong>
            <span>
              Пока нет данных о том, что сохранено. Ничего не показываем наугад.
            </span>
          </div>
        )}
      </Panel>

      <Panel
        title="Записи памяти"
        icon={<Database size={16} />}
        aside={
          <div className="memory-panel-tools">
            <span className="tag mono">{entries.length}</span>
            <button
              type="button"
              className="link"
              disabled={busy}
              onClick={() => void copyExport()}
            >
              Скопировать копию
            </button>
          </div>
        }
      >
        <form className="memory-toolbar" onSubmit={submitSearch}>
          <label className="memory-search">
            <Search size={14} aria-hidden="true" />
            <input
              value={queryDraft}
              onChange={(event) => setQueryDraft(event.target.value)}
              placeholder="Ключ, значение или источник"
              aria-label="Поиск по памяти"
            />
          </label>
          <select
            value={categoryDraft}
            onChange={(event) => setCategoryDraft(event.target.value)}
            aria-label="Категория памяти"
          >
            <option value="">Все категории</option>
            {CATEGORY_OPTIONS.map(([value, label]) => (
              <option key={value} value={value}>
                {label}
              </option>
            ))}
          </select>
          <label className="memory-check">
            <input
              type="checkbox"
              checked={filters.includeDisabled}
              onChange={toggleIncludeDisabled}
            />
            выключенные
          </label>
          <label
            className="memory-check"
            title="Локальный hashing-эмбеддинг: совпадения слов и пар, без нейромодели"
          >
            <input
              type="checkbox"
              checked={filters.similar}
              onChange={toggleSimilar}
            />
            искать похожее
          </label>
          <button type="submit" className="button button--primary" disabled={loading}>
            Найти
          </button>
          <button
            type="button"
            className="button"
            disabled={loading}
            onClick={resetSearch}
          >
            Сброс
          </button>
          <button
            type="button"
            className="button"
            disabled={loading}
            onClick={() => void loadEntries()}
          >
            <RefreshCw size={13} /> Обновить
          </button>
        </form>

        <details className="memory-add">
          <summary>
            <Plus size={14} /> Добавить запись
          </summary>
          <form className="memory-add__form" onSubmit={submitEntry}>
            <select
              value={draft.category}
              onChange={(event) =>
                setDraft((current) => ({
                  ...current,
                  category: event.target.value,
                }))
              }
              aria-label="Категория новой записи"
            >
              {CATEGORY_OPTIONS.map(([value, label]) => (
                <option key={value} value={value}>
                  {label}
                </option>
              ))}
            </select>
            <input
              value={draft.key}
              onChange={(event) =>
                setDraft((current) => ({ ...current, key: event.target.value }))
              }
              placeholder="Ключ"
              aria-label="Ключ новой записи"
              required
            />
            <input
              value={draft.value}
              onChange={(event) =>
                setDraft((current) => ({
                  ...current,
                  value: event.target.value,
                }))
              }
              placeholder="Значение"
              aria-label="Значение новой записи"
              required
            />
            <button type="submit" className="button" disabled={busy}>
              Сохранить
            </button>
          </form>
        </details>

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

        {loading ? (
          <div className="empty">
            <RefreshCw size={20} />
            <strong>Загружаю сохранённые записи</strong>
            <span>Получаю ваши данные из приложения.</span>
          </div>
        ) : entries.length > 0 ? (
          <div className="table-wrap">
            <table className="memory-table memory-table--entries">
              <thead>
                <tr>
                  <th scope="col">Категория</th>
                  <th scope="col">Ключ</th>
                  <th scope="col">Значение</th>
                  <th scope="col">Обновлено</th>
                  <th scope="col">Источник</th>
                  <th scope="col">Состояние</th>
                  <th scope="col">Действия</th>
                </tr>
              </thead>
              <tbody>
                {entries.map((entry) => (
                  <tr key={entry.id}>
                    <td>
                      <span className="tag">{categoryLabel(entry.category)}</span>
                    </td>
                    <td className="mono memory-entry-key">{entry.key}</td>
                    <td>
                      <span className="memory-value" title={entry.value}>
                        {entry.value}
                      </span>
                    </td>
                    <td className="mono memory-when">
                      {formatWhen(entry.updatedAtMs)}
                    </td>
                    <td>
                      <span className="memory-source">{entry.source}</span>
                    </td>
                    <td>
                      <span
                        className={
                          entry.disabled
                            ? "domain-state domain-state--off"
                            : "domain-state"
                        }
                      >
                        {entry.disabled ? "скрыта" : "активна"}
                      </span>
                    </td>
                    <td>
                      <div className="memory-actions">
                        <button
                          type="button"
                          className="link"
                          disabled={busy}
                          onClick={() => setEditing({ id: entry.id, value: entry.value })}
                        >
                          изменить
                        </button>
                        <button
                          type="button"
                          className="link"
                          disabled={busy}
                          onClick={() => void toggleEntry(entry)}
                        >
                          {entry.disabled ? "вернуть" : "скрыть"}
                        </button>
                        <button
                          type="button"
                          className="link link--danger"
                          disabled={busy}
                          onClick={() => void forgetEntry(entry)}
                        >
                          <Trash2 size={12} /> удалить
                        </button>
                      </div>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        ) : (
          <div className="empty empty--page">
            <Database size={24} />
            <strong>Записей не найдено</strong>
            <span>
              {filters.query || filters.category
                ? "Под текущий фильтр ничего не подходит. Сбросьте поиск или измените категорию."
                : "Долговременная память пока пуста. Добавьте запись или дайте IXI задачу."}
            </span>
          </div>
        )}
        {editing ? <div className="notice notice--warn" role="dialog" aria-label="Редактирование записи">
          <label>Новое значение<textarea value={editing.value} onChange={(event) => setEditing({ ...editing, value: event.target.value })} rows={3} /></label>
          <button type="button" className="button button--primary" disabled={busy || !editing.value.trim()} onClick={() => void saveEditedEntry()}>Сохранить новую версию</button>
          <button type="button" className="button" onClick={() => setEditing(null)}>Отмена</button>
        </div> : null}
        <p className="note">
          Показаны последние 200 записей. Можно искать по названию, содержимому
          или источнику; дополнительные сведения приведены выше.
        </p>
      </Panel>

      <div className="page-grid">
        <Panel title="Границы хранения" icon={<ShieldCheck size={16} />}>
          <ul className="facts">
            <li>
              <span>Сырой звук</span>
              <strong>не хранится</strong>
            </li>
            <li>
              <span>Снимки экрана</span>
              <strong>не хранятся</strong>
            </li>
            <li>
              <span>Пароли и токены</span>
              <strong>вне памяти</strong>
            </li>
          </ul>
          <p className="note">
            В таблице только реальные домены ixi-memory. Отключение домена
            останавливает новые записи, но не удаляет существующие; удаление
            записи необратимо.
          </p>
        </Panel>

        <Panel title="Сводка памяти" icon={<Layers size={16} />}>
          <ul className="facts">
            <li>
              <span>По данным компьютера</span>
              <strong>
                {telemetry?.memoryEntries != null
                  ? `${telemetry.memoryEntries} записей`
                  : "нет данных"}
              </strong>
            </li>
            <li>
              <span>Состояние</span>
              <strong>{statusLabel(memory?.status ?? "initializing")}</strong>
            </li>
            <li>
              <span>Хранится</span>
              <strong>На этом компьютере</strong>
            </li>
          </ul>
          <p className="note">
            Сводка и список записей берутся из одного хранилища. Иногда они
            могут обновиться в разные моменты.
          </p>
        </Panel>

        <Panel title="Обслуживание" icon={<Eraser size={16} />}>
          <div className="memory-retention">
            <label htmlFor="retention-days">
              Хранить историю, дней
              <input
                id="retention-days"
                type="number"
                min={1}
                max={3650}
                value={retentionDays}
                onChange={(event) => setRetentionDays(event.target.value)}
              />
            </label>
            <button
              type="button"
              className="button"
              disabled={busy}
              onClick={() => void pruneOldRecords()}
            >
              Очистить старые
            </button>
          </div>
          <p className="note">
            Удаляет историю задач, результаты инструментов, устаревшие агрегаты
            статистики и журнал изменений записей. Предпочтения, правила и
            заметки не затрагиваются; перед очисткой создаётся резервная копия.
          </p>
          {pruneReport ? (
            <ul className="facts">
              <li>
                <span>Старше</span>
                <strong>{formatWhen(pruneReport.cutoffMs)}</strong>
              </li>
              <li>
                <span>Задачи</span>
                <strong>{pruneReport.taskHistory}</strong>
              </li>
              <li>
                <span>Инструменты</span>
                <strong>{pruneReport.toolResults}</strong>
              </li>
              <li>
                <span>Статистика</span>
                <strong>{pruneReport.statistics}</strong>
              </li>
              <li>
                <span>История записей</span>
                <strong>{pruneReport.entryHistory}</strong>
              </li>
              <li>
                <span>Размер базы</span>
                <strong>
                  {formatBytes(pruneReport.beforeBytes)} →{" "}
                  {formatBytes(pruneReport.afterBytes)}
                </strong>
              </li>
              <li>
                <span>Резервная копия</span>
                <strong
                  className="memory-backup"
                  title={pruneReport.backupPath}
                >
                  {pruneReport.backupPath.split(/[\\/]/).pop() ?? "создана"}
                </strong>
              </li>
            </ul>
          ) : (
            <p className="note">
              Отчёт появится после очистки. Без подтверждения и резервной копии
              удаление не выполняется.
            </p>
          )}

          <details className="memory-add memory-import">
            <summary>
              <Upload size={14} /> Восстановить из копии
            </summary>
            <div className="memory-import__body">
              <input
                type="file"
                accept=".json,application/json"
                onChange={(event) => void readImportFile(event)}
                aria-label="Файл JSON памяти"
              />
              <textarea
                value={importJson}
                onChange={(event) => setImportJson(event.target.value)}
                rows={4}
                placeholder="Или вставьте содержимое файла резервной копии"
                aria-label="Содержимое резервной копии"
              />
              <label className="memory-check">
                <input
                  type="checkbox"
                  checked={importReplace}
                  onChange={(event) => {
                    setImportReplace(event.target.checked);
                    if (!event.target.checked) {
                      setReplaceWord("");
                    }
                  }}
                />
                Заменить память целиком
              </label>
              {importReplace ? (
                <label className="memory-import__confirm">
                  Введите ЗАМЕНИТЬ
                  <input
                    value={replaceWord}
                    onChange={(event) => setReplaceWord(event.target.value)}
                    aria-label="Подтверждение замены памяти"
                    autoComplete="off"
                  />
                </label>
              ) : null}
              <button
                type="button"
                className="button"
                disabled={
                  busy ||
                  !importJson.trim() ||
                  (importReplace && replaceWord.trim() !== "ЗАМЕНИТЬ")
                }
                onClick={() => void importMemory()}
              >
                Восстановить
              </button>
              <p className="note">
                Слияние обновляет совпадающие ключи и добавляет новые. Замена
                удаляет текущие записи. В обоих случаях сначала создаётся
                резервная копия; формат проверяется до изменения базы.
              </p>
              {importReport ? (
                <div className="memory-import__report">
                  <strong>
                    Импорт: {importReport.mode === "replace" ? "замена" : "слияние"}
                  </strong>
                  <span>
                    Настройки {importReport.settings} · записи{" "}
                    {importReport.entries} · заметки {importReport.notes} ·
                    правила {importReport.rules} · задачи{" "}
                    {importReport.taskHistory} · статистика {importReport.stats}
                  </span>
                  <span>
                    Размер: {formatBytes(importReport.beforeBytes)} →{" "}
                    {formatBytes(importReport.afterBytes)} · копия:{" "}
                    {importReport.backupPath.split(/[\\/]/).pop() ?? "создана"}
                  </span>
                </div>
              ) : null}
            </div>
          </details>
        </Panel>

        <Panel title="Дубликаты" icon={<Copy size={16} />}>
          <div className="memory-retention">
            <button
              type="button"
              className="button"
              disabled={dedupLoading}
              onClick={() => void loadDuplicates()}
            >
              {dedupLoading ? "Анализ…" : "Показать отчёт"}
            </button>
          </div>
          <p className="note">
            Отчёт ищет повторные факты (одинаковый домен и значение под разными
            ключами) и дубликаты заметок. Это только анализ — ничего не удаляется
            автоматически: решение за вами.
          </p>
          {dedupReport ? (
            dedupReport.totalDuplicates === 0 ? (
              <p className="note">
                Дубликаты не найдены: память не содержит повторных записей.
              </p>
            ) : (
              <>
                <p className="note">
                  Найдено <strong>{dedupReport.totalDuplicates}</strong> лишних
                  копий.
                </p>
                {dedupReport.entryGroups.length > 0 ? (
                  <section className="memory-dedup">
                    <h3>Записи памяти</h3>
                    <ul>
                      {dedupReport.entryGroups.map((group, index) => (
                        <li key={`e${index}`}>
                          <div>
                            <strong>{group.domain}</strong>
                            <span title={group.value}>
                              {truncateValue(group.value)}
                            </span>
                          </div>
                          <small>id: {group.duplicates.join(", ")}</small>
                        </li>
                      ))}
                    </ul>
                  </section>
                ) : null}
                {dedupReport.noteGroups.length > 0 ? (
                  <section className="memory-dedup">
                    <h3>Заметки</h3>
                    <ul>
                      {dedupReport.noteGroups.map((group, index) => (
                        <li key={`n${index}`}>
                          <div>
                            <strong>{group.domain}</strong>
                            <span title={group.value}>
                              {truncateValue(group.value)}
                            </span>
                          </div>
                          <small>id: {group.duplicates.join(", ")}</small>
                        </li>
                      ))}
                    </ul>
                  </section>
                ) : null}
              </>
            )
          ) : (
            <p className="note">
              Отчёт появится после нажатия «Показать отчёт».
            </p>
          )}
        </Panel>
      </div>

      <p className="note memory-foot">
        <HardDrive size={14} /> База: %LOCALAPPDATA%\IXI\memory.sqlite
      </p>
    </div>
  );
}
