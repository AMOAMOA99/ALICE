import { useCallback, useEffect, useState, type FormEvent } from "react";
import { Files, LayoutGrid, Power, RefreshCw, Search, Server, ShieldCheck, Trash2 } from "lucide-react";
import { bridge, hasCore } from "../lib/bridge";
import { messageOf } from "../lib/format";
import type { FileMovePreview, IndexedFile, ProcessInfo, ScheduleDraft, UnitStatus, WindowInfo } from "../lib/types";
import { Panel } from "../components/Panel";

export function OperationsPage() {
  const [processes, setProcesses] = useState<ProcessInfo[]>([]);
  const [windows, setWindows] = useState<WindowInfo[]>([]);
  const [services, setServices] = useState<UnitStatus[]>([]);
  const [files, setFiles] = useState<IndexedFile[]>([]);
  const [roots, setRoots] = useState<Array<{ path: string; enabled: boolean }>>([]);
  const [layouts, setLayouts] = useState<Array<{ name: string; windows: unknown[] }>>([]);
  const [schedules, setSchedules] = useState<ScheduleDraft[]>([]);
  const [temperatures, setTemperatures] = useState<{ available: boolean; sensors: Array<{ sensor: string; celsius: number; source: string }>; note: string } | null>(null);
  const [servicesNote, setServicesNote] = useState<string | null>(null);
  const [preview, setPreview] = useState<FileMovePreview | null>(null);
  const [query, setQuery] = useState("");
  const [processQuery, setProcessQuery] = useState("");
  const [rootDraft, setRootDraft] = useState("");
  const [target, setTarget] = useState("");
  const [layoutName, setLayoutName] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const load = useCallback(async () => {
    if (!hasCore()) return;
    setBusy(true);
    setError(null);
    try {
      const [nextProcesses, nextWindows, servicesResult, nextRoots, nextLayouts, nextSchedules, nextTemperatures] = await Promise.all([
        bridge.systemProcesses(),
        bridge.systemWindows(),
        bridge.systemServices().then(
          (value) => ({ value, note: null }),
          (cause: unknown) => ({ value: [] as UnitStatus[], note: messageOf(cause) }),
        ),
        bridge.filesystemRoots(),
        bridge.windowLayouts(),
        bridge.scheduleDrafts(),
        bridge.systemTemperature(),
      ]);
      setProcesses(nextProcesses);
      setWindows(nextWindows);
      setServices(servicesResult.value);
      setServicesNote(servicesResult.note);
      setRoots(nextRoots);
      setLayouts(nextLayouts);
      setSchedules(nextSchedules);
      setTemperatures(nextTemperatures);
    } catch (cause) { setError(messageOf(cause)); }
    finally { setBusy(false); }
  }, []);
  useEffect(() => { void load(); }, [load]);

  const searchFiles = async (event: FormEvent) => {
    event.preventDefault();
    if (!query.trim()) return;
    try { setFiles(await bridge.filesystemSearch(query.trim(), { limit: 100 })); }
    catch (cause) { setError(messageOf(cause)); }
  };
  const searchProcesses = async (event: FormEvent) => {
    event.preventDefault();
    try { setProcesses(await bridge.systemProcesses(processQuery.trim() || undefined)); }
    catch (cause) { setError(messageOf(cause)); }
  };
  const addRoot = async (event: FormEvent) => {
    event.preventDefault();
    try { await bridge.filesystemRootSet(rootDraft, true); setRoots(await bridge.filesystemRoots()); setRootDraft(""); }
    catch (cause) { setError(messageOf(cause)); }
  };
  const indexRoot = async (root: string) => {
    try {
      const result = await bridge.filesystemIndex(root);
      setError(`Индексировано: ${result.indexed}; пропущено: ${result.skipped}${result.truncated ? "; достигнут лимит, повторите проход" : ""}.`);
    }
    catch (cause) { setError(messageOf(cause)); }
  };
  const movePreview = async () => {
    const selected = Array.from(document.querySelectorAll<HTMLInputElement>("[data-file-select]:checked"));
    const paths = selected.map((input) => input.dataset.fileSelect).filter((path): path is string => Boolean(path));
    if (!target.trim() || paths.length === 0) return;
    try { setPreview(await bridge.filesystemMovePreview(paths, target.trim())); }
    catch (cause) { setError(messageOf(cause)); }
  };
  const commitMove = async () => {
    if (!preview || !window.confirm(`Переместить ${preview.files.length} файлов? Список назначения будет проверен повторно.`)) return;
    try { await bridge.filesystemMoveCommit(preview.token, true); setPreview(null); setFiles([]); }
    catch (cause) { setError(messageOf(cause)); }
  };
  const recoverMove = async () => {
    const token = window.prompt("Токен операции переноса для восстановления");
    if (!token?.trim()) return;
    try {
      const result = await bridge.fileRecover(token.trim());
      setError(`Восстановлено файлов: ${result.recovered}.`);
    } catch (cause) { setError(messageOf(cause)); }
  };
  const addPowerSchedule = async () => {
    const at = window.prompt("Дата и время, например 2026-11-01T23:00");
    if (!at) return;
    const atMs = new Date(at).getTime();
    if (!Number.isFinite(atMs) || atMs <= Date.now()) { setError("Укажите корректное время в будущем."); return; }
    try {
      const message = window.prompt("Текст локального напоминания (до 500 символов)");
      if (!message?.trim() || message.length > 500) { setError("Текст напоминания обязателен и должен быть не длиннее 500 символов."); return; }
      const id = await bridge.scheduleDraft("Локальное напоминание", {
        trigger: { kind: "at", atMs },
        action: { kind: "notify", args: { message: message.trim() } },
      });
      await bridge.scheduleSetEnabled(String(id), true);
      setSchedules(await bridge.scheduleDrafts());
      setError(`Локальное уведомление #${id} включено.`);
    } catch (cause) { setError(messageOf(cause)); }
  };
  const saveLayout = async (event: FormEvent) => {
    event.preventDefault();
    try { await bridge.windowLayoutSave(layoutName); setLayouts(await bridge.windowLayouts()); setLayoutName(""); }
    catch (cause) { setError(messageOf(cause)); }
  };

  return <div className="stack">
    {error ? <div className="notice notice--error" role="alert">{error}</div> : null}
    <Panel title="Процессы и службы" icon={<Server size={16} />} aside={<button className="button" onClick={() => void load()} disabled={busy}><RefreshCw size={13} /> Обновить</button>}>
      <h3>Процессы ({processes.length})</h3>
      <form className="knowledge__form" onSubmit={(event) => void searchProcesses(event)}><input aria-label="Фильтр процессов" value={processQuery} onChange={(event) => setProcessQuery(event.target.value)} placeholder="Фильтр по имени процесса" /><button className="button" type="submit"><Search size={13} /> Фильтр</button></form>
      <div className="table-wrap"><table className="memory-table"><thead><tr><th>Процесс</th><th>PID</th><th>Память</th><th>Действие</th></tr></thead><tbody>{processes.slice(0, 100).map((item) => <tr key={item.pid}><td>{item.name}</td><td>{item.pid}</td><td>{Math.round(item.memoryBytes / 1024 / 1024)} MiB</td><td><button className="button button--tiny" onClick={() => { if (window.confirm(`Завершить ${item.name} (PID ${item.pid})?`)) void bridge.systemProcessTerminate(item.pid, false, true).then(load).catch((cause) => setError(messageOf(cause))); }}><Trash2 size={12} /> Завершить</button></td></tr>)}</tbody></table></div>
      <h3>Службы ({services.length})</h3>
      {servicesNote ? <p className="note" role="status">Перечень служб недоступен: {servicesNote}</p> : services.length > 0 ? <ul className="plain-list">{services.slice(0, 80).map((unit) => <li key={unit.unit}><span>{unit.unit}</span><span>{unit.state}</span></li>)}</ul> : <p className="note">Службы не обнаружены.</p>}
    </Panel>
    <Panel title="Поиск файлов" icon={<Files size={16} />}>
      <p className="note">Индексируется только каталог, явно добавленный вами. Перемещение доступно лишь после preview и подтверждения; восстановление заблокируется при конфликте путей.</p>
      <form className="knowledge__form" onSubmit={(event) => void addRoot(event)}><input aria-label="Разрешённый каталог" value={rootDraft} onChange={(event) => setRootDraft(event.target.value)} placeholder="Путь к каталогу для индексации" /><button className="button" type="submit">Разрешить каталог</button></form>
      <ul className="plain-list">{roots.map(({ path, enabled }) => <li key={path}><span className="mono">{path} · {enabled ? "разрешён" : "выключен"}</span>{enabled ? <button className="button button--tiny" onClick={() => void indexRoot(path)}>Индексировать</button> : <button className="button button--tiny" onClick={() => void bridge.filesystemRootSet(path, true).then(() => bridge.filesystemRoots()).then(setRoots).catch((cause) => setError(messageOf(cause)))}>Включить</button>}<button className="button button--tiny" onClick={() => void bridge.filesystemRootSet(path, false).then(() => bridge.filesystemRoots()).then(setRoots).catch((cause) => setError(messageOf(cause)))}>Выключить</button></li>)}</ul>
      <form className="knowledge__form" onSubmit={(event) => void searchFiles(event)}><input aria-label="Поиск файлов" value={query} onChange={(event) => setQuery(event.target.value)} placeholder="Искать по имени файла" /><button className="button" type="submit"><Search size={13} /> Найти</button></form>
      {files.map((file) => <label className="learning-skills" key={file.path}><input data-file-select={file.path} type="checkbox" /><span>{file.name}</span><span className="learning-skills__state">{file.path}</span></label>)}
      {files.length ? <div className="knowledge__form"><input aria-label="Папка назначения" value={target} onChange={(event) => setTarget(event.target.value)} placeholder="Папка назначения внутри корня" /><button className="button" onClick={() => void movePreview()}>Предпросмотр</button></div> : null}
      {preview ? <div className="notice notice--warn"><p>Перенос {preview.files.length} файлов из {preview.sourceRoot} в {preview.targetRoot}; срок до {new Date(preview.expiresMs).toLocaleTimeString("ru-RU")}.</p><ul>{preview.files.map((file) => <li key={file}>{file}</li>)}</ul><button className="button button--primary" onClick={() => void commitMove()}>Подтвердить перенос</button><button className="button" onClick={() => { setPreview(null); setTarget(""); }}>Отмена</button></div> : null}
      <button className="button" onClick={() => void recoverMove()}>Восстановить перенос по токену</button>
    </Panel>
    <Panel title="Окна и раскладки" icon={<LayoutGrid size={16} />}>
      <ul className="plain-list">{windows.map((window) => <li key={window.id}><span>{window.title} · PID {window.processId ?? "—"} {window.active ? "· активно" : ""}</span>{window.visible && !window.active ? <button className="button button--tiny" onClick={() => void bridge.windowLayoutApply(layouts[0]?.name ?? "").then((result) => setError(result.note)).catch((cause) => setError(messageOf(cause)))}>Фокус (через раскладку)</button> : null}</li>)}</ul>
      <form className="knowledge__form" onSubmit={(event) => void saveLayout(event)}><input aria-label="Название раскладки" value={layoutName} onChange={(event) => setLayoutName(event.target.value)} placeholder="Название раскладки" /><button className="button" type="submit">Сохранить текущие окна</button></form>
      {layouts.map((layout) => <div className="learning-skills" key={layout.name}><span>{layout.name}</span><span>{layout.windows.length} окон</span><button className="button button--tiny" onClick={() => void bridge.windowLayoutApply(layout.name).then((result) => setError(result.note)).catch((cause) => setError(messageOf(cause)))}>Восстановить фокус</button></div>)}
      <p className="note">Платформенный контракт умеет вернуть известные окна на передний план; точная раскладка/перемещение окон и виртуальные рабочие столы пока не предоставлены ОС адаптером.</p>
    </Panel>
    <Panel title="Локальные уведомления" icon={<Power size={16} />}>
      <p className="note">Одноразовое уведомление покажется системным сообщением в установленное время. Сон и гибернация автоматически не запускаются.</p>
      <div className="schedule-toolbar">
        <button className="button" onClick={() => void addPowerSchedule()}>Создать напоминание</button>
        <button className="button button--tiny schedule-refresh" onClick={() => void bridge.scheduleDrafts().then(setSchedules).catch((cause) => setError(messageOf(cause)))}><ShieldCheck size={13} /> Обновить</button>
      </div>
      {schedules.length ? <ul className="schedule-list">{schedules.map((schedule) => <li className="schedule-item" key={schedule.id}>
        <span>{schedule.name} · {schedule.enabled ? `включено · ${schedule.nextRunMs ? new Date(schedule.nextRunMs).toLocaleString("ru-RU") : "ожидает"}` : "выключено"}</span>
        {schedule.enabled
          ? <button className="button button--tiny" onClick={() => void bridge.scheduleSetEnabled(schedule.id, false).then(() => bridge.scheduleDrafts()).then(setSchedules).catch((cause) => setError(messageOf(cause)))}>Отключить</button>
          : <button className="button button--tiny" onClick={() => void bridge.scheduleSetEnabled(schedule.id, true).then(() => bridge.scheduleDrafts()).then(setSchedules).catch((cause) => setError(messageOf(cause)))}>Включить</button>}
        {!schedule.enabled && <button className="button button--tiny" onClick={() => void bridge.scheduleDelete(schedule.id).then(() => bridge.scheduleDrafts()).then(setSchedules).catch((cause) => setError(messageOf(cause)))}><Trash2 size={12} /> Удалить</button>}
      </li>)}</ul> : <p className="schedule-empty">Напоминаний пока нет.</p>}
    </Panel>
    <Panel title="Температурные датчики" icon={<Server size={16} />}>
      {temperatures?.available ? <ul className="plain-list">{temperatures.sensors.map((item, index) => <li key={`${item.sensor}-${index}`}><span>{item.sensor}</span><span>{item.celsius.toFixed(1)} °C · {item.source}</span></li>)}</ul> : <p className="note">{temperatures?.note ?? "Данные датчиков не загружены."}</p>}
    </Panel>
  </div>;
}
