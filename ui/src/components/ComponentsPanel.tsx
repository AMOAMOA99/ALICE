import { HardDrive } from "lucide-react";
import { useCallback, useState } from "react";
import { bridge } from "../lib/bridge";
import { usePolled } from "../hooks/usePolled";
import { messageOf } from "../lib/format";
import type { ModelUpdatesReport } from "../lib/types";
import { Panel } from "./Panel";

// Файлы меняются только при установке и удалении, поэтому редкий опрос
// достаточен: чаще — значит читать диск ради самого чтения.
const POLL_MS = 60_000;

// Статусы приходят из ядра по-английски (так они же лежат в JSON), а человеку
// нужен русский текст: сырое «different» рядом с «МиБ» читается как сбой.
const STATUS_LABEL: Record<string, string> = {
  missing: "файла нет",
  different: "размер отличается",
  broken: "файл повреждён",
  unknown: "нет в каталоге этой сборки",
  current: "актуально",
};

/**
 * Панель файлов компонентов: что лежит на диске и что с этим не так.
 *
 * Отличается от панели состояния намеренно: та говорит вердиктом («модель не
 * загружена»), эта — фактом («вместо модели лежит 502»). Действия у них тоже
 * разные, и смешивать их в одну строку значит потерять разницу.
 *
 * Когда всё в порядке, панель молчит одной спокойной строкой: список девяти
 * установленных моделей ради самого списка — шум.
 */
export function ComponentsPanel() {
  const { data, error, refresh } = usePolled(() => bridge.componentsReport(), POLL_MS);
  const [failure, setFailure] = useState<string | null>(null);
  const [updates, setUpdates] = useState<ModelUpdatesReport | null>(null);

  const check = useCallback(async () => {
    setFailure(null);
    try {
      await bridge.componentsReport();
      refresh();
    } catch (cause) {
      setFailure(messageOf(cause));
    }
  }, [refresh]);

  // Проверка обновлений ходит в сеть, поэтому только по нажатию: опрос панели
  // не должен превращаться в фоновый запрос к GitHub каждую минуту.
  const checkUpdates = useCallback(async () => {
    setFailure(null);
    try {
      setUpdates(await bridge.modelsUpdate());
    } catch (cause) {
      setFailure(messageOf(cause));
    }
  }, []);

  const problems = (data?.models ?? []).filter((model) => model.problem !== null);
  const orphans = data?.orphans ?? [];
  const pending = (updates?.models ?? []).filter((model) => model.needsDownload);

  return (
    <Panel
      title="Установленные файлы для IXI"
      icon={<HardDrive size={16} />}
      aside={
        data ? (
          <span className="knowledge__aside">
            <button type="button" className="link" onClick={() => void check()}>
              проверить
            </button>
            <button type="button" className="link" onClick={() => void checkUpdates()}>
              обновления
            </button>
          </span>
        ) : null
      }
    >
      {error ? <p className="notice notice--error">{messageOf(error)}</p> : null}
      {failure ? <p className="notice notice--error">{failure}</p> : null}

      {data ? (
        <>
          <p className="knowledge__note">{data.note}</p>
          {!data.server ? (
            <p className="notice notice--warn">
              Движок не найден: модели могут лежать на диске, но запустить их нечем
            </p>
          ) : null}
          {problems.length > 0 ? (
            <ul className="knowledge__pages">
              {problems.map((model) => (
                <li key={model.id} className="knowledge__page">
                  <span className="knowledge__title">{model.file}</span>
                  <span className="knowledge__meta">{model.problem}</span>
                </li>
              ))}
            </ul>
          ) : null}
          {orphans.length > 0 ? (
            <ul className="knowledge__pages">
              {orphans.map((orphan) => (
                <li key={orphan.file} className="knowledge__page">
                  <span className="knowledge__title">{orphan.file}</span>
                  <span className="knowledge__meta">
                    лишний файл · {orphan.sizeMib} МиБ
                  </span>
                </li>
              ))}
            </ul>
          ) : null}
          {updates ? (
            <>
              <p className="knowledge__note">{updates.note}</p>
              {pending.length > 0 ? (
                <ul className="knowledge__pages">
                  {pending.map((model) => (
                    <li key={model.id} className="knowledge__page">
                      <span className="knowledge__title">{model.file}</span>
                      <span className="knowledge__meta">
                        {model.known
                          ? `${STATUS_LABEL[model.status] ?? model.status} · в релизе ${model.remoteBytes} байт`
                          : "нет в каталоге этой сборки"}
                      </span>
                    </li>
                  ))}
                </ul>
              ) : null}
            </>
          ) : null}
        </>
      ) : null}
    </Panel>
  );
}
