import { HardDrive } from "lucide-react";
import { useCallback, useState } from "react";
import { bridge } from "../lib/bridge";
import { usePolled } from "../hooks/usePolled";
import { messageOf } from "../lib/format";
import { Panel } from "./Panel";

// Файлы меняются только при установке и удалении, поэтому редкий опрос
// достаточен: чаще — значит читать диск ради самого чтения.
const POLL_MS = 60_000;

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

  const check = useCallback(async () => {
    setFailure(null);
    try {
      await bridge.componentsReport();
      refresh();
    } catch (cause) {
      setFailure(messageOf(cause));
    }
  }, [refresh]);

  const problems = (data?.models ?? []).filter((model) => model.problem !== null);
  const orphans = data?.orphans ?? [];

  return (
    <Panel
      title="Файлы компонентов"
      icon={<HardDrive size={16} />}
      aside={
        data ? (
          <button type="button" className="link" onClick={() => void check()}>
            проверить
          </button>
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
        </>
      ) : null}
    </Panel>
  );
}
