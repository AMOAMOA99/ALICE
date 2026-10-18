# UIA-воркер ALICE

Воркер читает структуру интерфейса Windows через UI Automation (COM) и
общается с ядром построчным JSON через stdin/stdout.

## Зависимости

* Python 3.10+;
* пакет `uiautomation` (ставится вручную, вне репозитория):

```powershell
python -m pip install uiautomation
```

Если пакета нет, воркер пишет `{"type":"error",...}` и завершается; ядро
возвращает `Unavailable`, а не пустое дерево.

## Протокол

Запрос — одна JSON-строка на команду. Ответ — одна JSON-строка.

| Команда | Поля | Ответ |
|---|---|---|
| `probe` | — | `{"type":"probe","version":"2.0.29"}` |
| `tree` | `max_depth` 1–32, `max_nodes` 1–20000 | `window_title`, `process_id`, `nodes[]`, `truncated` |
| `find` | `name`, `role`, `automation_id`, `max_results` 1–200 | `nodes[]` |
| `shutdown` | — | завершение процесса |

Узел: `path` (индексы от корня), `depth`, `role`, `name`, `automation_id`,
`class_name`, `bounds {x,y,width,height}`, `enabled`, `offscreen`,
`is_password`, `patterns[]`, `child_count`.

## Правила

* поля с `IsPassword = true` не отдают имя и значение;
* дерево ограничено глубиной и числом узлов; `truncated` сообщает об
  обрезании;
* воркер только читает, действий не выполняет;
* координаты — физические пиксели рабочего стола;
* поток принудительно UTF-8 (`reconfigure`), иначе редкие символы ломают
  JSON на консоли Windows.

## Ограничения

* приложения с собственным рендерингом могут не отдавать дерево;
* UIA не является заменой OCR для canvas/изображений;
* воркер — отдельный процесс: тайм-аут и перезапуск контролирует ядро.
