import { useCallback, useEffect, useRef, useState } from "react";

export interface Polled<T> {
  data: T | null;
  error: string | null;
  loading: boolean;
  refresh: () => void;
}

// Опрос снимка без наложения запросов: пока прошлый запрос не завершён,
// новый не отправляется. Ошибка не стирает последние данные — панель
// показывает их с пометкой «устарело», а не пустоту.
export function usePolled<T>(
  load: () => Promise<T>,
  intervalMs: number,
  enabled = true,
): Polled<T> {
  const [data, setData] = useState<T | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(enabled);
  const inFlight = useRef(false);
  const mounted = useRef(true);
  const loadRef = useRef(load);
  loadRef.current = load;

  const refresh = useCallback(() => {
    if (!enabled || inFlight.current) {
      return;
    }
    inFlight.current = true;
    setLoading(true);
    void loadRef
      .current()
      .then((value) => {
        if (!mounted.current) {
          return;
        }
        setData(value);
        setError(null);
      })
      .catch((cause: unknown) => {
        if (!mounted.current) {
          return;
        }
        setError(cause instanceof Error ? cause.message : "Ошибка запроса");
      })
      .finally(() => {
        inFlight.current = false;
        if (mounted.current) {
          setLoading(false);
        }
      });
  }, [enabled]);

  useEffect(() => {
    mounted.current = true;
    if (!enabled) {
      return;
    }
    refresh();
    const timer = window.setInterval(refresh, intervalMs);
    return () => {
      mounted.current = false;
      window.clearInterval(timer);
    };
  }, [enabled, intervalMs, refresh]);

  return { data, error, loading, refresh };
}

// Тикающие часы для длительности запроса и шапки.
export function useNow(intervalMs = 1000): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), intervalMs);
    return () => window.clearInterval(timer);
  }, [intervalMs]);
  return now;
}
