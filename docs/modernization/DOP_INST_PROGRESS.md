# ALICE — прогресс по `dop_inst.txt`

Дата: 2026-10-21 · Версия: 0.12.0 · Baseline: `056c824`, тег `baseline-0.12.0`

Формат — `dop_inst.txt` §9: процент по проверенным критериям, а не по строкам.
План — `docs/modernization/DOP_INST_PLAN.md`; аудит и матрица 72 требований —
`docs/audit/DOP_INST_AUDIT.md`.

## Сводка

```text
Готовность по матрице (строго, только V): 25,0 % (18 из 72)
V + реализованное:                        30,6 % (22 из 72)
С половинным весом частичного:             51,4 % (34,5 из 69, без гейтов)

Этап 0   — заморозка и baseline:          100 %
Этап 0.5 — безопасная очистка (A):        100 % (B отложено)
Этап 1   — единый аудит:                  100 %
Этап 2   — критические исправления:        60 % (P0 закрыт, метрики дальше)
Этап 4.1 — change detection / ROI:         35 % (ROI в verify; кэш захвата нет)
```

Проценты не сопоставимы с 53 % из `PROGRESS.md` (трек A–L, другие критерии).

## Этап 0 — заморозка и baseline

- Коммит `056c824`, тег `baseline-0.12.0`.
- `cargo fmt --check`, `clippy -D warnings` — 0; UI build — ок.
- Полный прогон: **83 набора, 765 passed, 0 failed, 2 ignored**.

## Этап 0.5 — очистка

- Инвентаризация: `target` 108 661 МБ, runtime 19 541 МБ, B ≈ 7,9 ГБ.
- Удалено A: 20,0 МБ временных артефактов.
- `target/` не удалён во время разработки — зафиксировано в
  `docs/maintenance/cleanup-report.md`.
- B/D не тронуты: нужно согласование.

## Этап 1 — аудит

- 20 крейтов, 59 216 строк Rust; 693 `#[test]`, 0 TODO/FIXME.
- Матрица 72 требований: 18 V / 4 I / 29 P / 18 A / 3 G.
- Главная поправка: `snapshot`, `target` (grounding), `verify`, OPAV,
  `experience`, единый `PermissionPolicy`, повторы в `alice-tasks/executor.rs`
  **уже реализованы**. CV не переписывается.

## Этап 2 — критические исправления (60 %)

Сделано:

1. `ui_criteria::navigation_buttons_really_switch_screens` переклассифицирован
   в ручной сценарий (`#[ignore]` + команда запуска). Продуктовый React-UI
   покрыт `vitest`: 6 файлов, 21 тест.
2. Ложная P0 снята: Permission Engine уже централизован
   (`PermissionPolicy` → `preflight`/`ToolBridge`/OPAV); план-уровневый гейт
   `DangerousUnconfirmed` — дополнение, не дубликат.
3. Документы актуализированы: `PROJECT_AUDIT.md`,
   `UI_TECHNOLOGY_DECISION.md`, `DECISIONS`, ADR-0018/0019.
4. Начат Этап 4.1 (ROI), см. ниже.

Осталось: измерения TTFT/first-audio/CV p50/p95 и повторная проверка
критериев этапа.

## Этап 4.1 — change detection / ROI (35 %)

Сделано в `crates/alice-autonomy/src/verify.rs`:

- `Observed::pixels_grid` — сетка яркости 16×16 (256 байт) и размер кадра;
- `Changes.regions` + `Changes.region` — число изменившихся ячеек и их
  bounding box в пикселях кадра;
- `Verification::describe()` сообщает «областей: N, bbox W×H в (x, y)» —
  это попадает в результат инструментов `ui.click`/`ui.type`/`ui.keys`;
- **один захват на снимок**: OCR и сетка читают один и тот же кадр (раньше
  экран захватывался дважды, и «до» могло различаться);
- сетка не хранит полный кадр; при смене размера кадра регион не выдаётся.

Тесты: 2 новых (`changed_pixels_report_a_bounding_box`,
`changed_grid_requires_same_frame_size`), обновлены 3 хелпера.
Проверки: `cargo test -p alice-autonomy --lib` — 66 passed;
`clippy -D warnings` — 0.

Не сделано: переиспользование неизменённых областей при следующем захвате
(кэш/ROI-захват), бенчмарк точности grounding/OCR.

## Изменённые файлы (этот заход)

- `crates/alice-ui/tests/ui_criteria.rs` — ручной сценарий;
- `crates/alice-autonomy/src/verify.rs` — сетка, ROI, один захват;
- `docs/audit/DOP_INST_AUDIT.md` — матрица и поправки;
- `docs/modernization/DOP_INST_PLAN.md` — сокращённый этап 4;
- `docs/modernization/PROGRESS.md` — указатель на новый трек;
- `docs/PROJECT_AUDIT.md`, `docs/UI_TECHNOLOGY_DECISION.md` — актуализация;
- `docs/modernization/DOP_INST_PROGRESS.md` — этот файл.

## Риски

1. ROI считается по сетке 16×16 с сэмплом одного пикселя на ячейку: мелкие
   изменения внутри ячейки могут не попасть в bbox, хотя `pixels_hash`
   изменится. Это ограничение метода, а не ошибка сравнения.
2. `verify.rs` — путь проверки живых действий; изменения покрыты unit-тестами,
   но живой клик не перепроверялся.
3. 9B/LoRA и Electron остаются гейтами.

## Следующие действия

1. Закрыть Этап 2: замерить TTFT, first-audio, CV p50/p95 на фиксированных
   сценариях.
2. Этап 4.1: ROI-кэш захвата (не переснимать неизменённые области).
3. Этап 4.2: сценарный бенчмарк grounding/OCR.
4. Этап 3: общесистемный admission control на базе `alice-resources`.
