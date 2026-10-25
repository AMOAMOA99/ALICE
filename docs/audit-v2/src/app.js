import { meta, verdict, targetCrates, invariants, fixes, contradictions, optimizations, roadmap, whatNotToDo, analogues, bestPractices, featuresToAdopt, modelOptimizations, speculativeDiagnosis, censorship, productImprovements, quickWins, uiPrinciples, uiImprovements, uiQuickWins, futureIdeas, knowledgeGraph, deepSpecs, fullArchitecture, detailedPlan, pcComplex, coreDiagnosis, deepOptimizations, masterPlanMd } from "./data.js";

const app = document.getElementById("app");
const tabsEl = document.getElementById("tabs");

const SECTIONS = [
  { id: "overview", label: "Обзор" },
  { id: "architecture", label: "Целевая архитектура" },
  { id: "fixes", label: "Правки" },
  { id: "contradictions", label: "Противоречия" },
  { id: "optimizations", label: "Оптимизации" },
  { id: "benchmarking", label: "Аналоги и практики" },
  { id: "models", label: "Модели и цензура" },
  { id: "product", label: "Продукт и эксплуатация" },
  { id: "ui", label: "Интерфейс" },
  { id: "future", label: "Новые идеи" },
  { id: "kgraph", label: "Граф знаний" },
  { id: "specs", label: "ASR / Матчер / Шифрование" },
  { id: "fullarch", label: "Полная архитектура" },
  { id: "core", label: "Ядро: диагностика" },
  { id: "deepopt", label: "Глубокая оптимизация" },
  { id: "masterplan", label: "Мастер-план v2" },
  { id: "detailed", label: "Подробный план" },
  { id: "complex", label: "Комплекс ПК и не только" },
  { id: "checklist", label: "План работ" },
  { id: "roadmap", label: "Порядок внедрения" },
];

let activeTab = "overview";
let fixFilter = "ALL";
let checklistFilter = "ALL";
let checklistDone = new Set();

/* Единый чек-лист: собирает все actionable-пункты из всех разделов. */
function buildChecklist() {
  const items = [];
  const push = (group, prio, title, detail) => items.push({ id: group + "-" + items.length, group, prio: prio || "P2", title, detail: detail || "" });
  for (const f of fixes) push("Архитектура", f.prio, f.title, f.problem + " → " + f.fix);
  for (const f of featuresToAdopt) push("Фичи", f.prio, f.feature, f.why + " (из " + f.from + ")");
  for (const o of modelOptimizations) push("Модели", o.prio, o.tech, o.action + " → " + o.effect);
  for (const p of productImprovements) push("Продукт", p.prio, p.title, p.action + " → " + p.effect);
  for (const p of uiImprovements) push("Интерфейс", p.prio, p.title, p.action + " → " + p.effect);
  for (const p of futureIdeas) push("Новые идеи", p.prio, p.title, p.idea + " → " + p.effect);
  return items;
}
const checklistItems = buildChecklist();
const checklistGroups = [...new Set(checklistItems.map((i) => i.group))];

function el(html) {
  const t = document.createElement("template");
  t.innerHTML = html.trim();
  return t.content.firstElementChild;
}

function esc(s) {
  return String(s).replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
}

function renderTabs() {
  tabsEl.innerHTML = "";
  for (const s of SECTIONS) {
    const b = document.createElement("button");
    b.className = "tab" + (s.id === activeTab ? " active" : "");
    b.textContent = s.label;
    b.dataset.id = s.id;
    b.addEventListener("click", () => { activeTab = s.id; renderTabs(); render(); });
    tabsEl.appendChild(b);
  }
}

function section(id, inner) {
  const s = document.createElement("section");
  s.id = "sec-" + id;
  s.className = id === activeTab ? "active" : "";
  s.appendChild(typeof inner === "string" ? el(inner) : inner);
  return s;
}

/* ---------- Overview ---------- */
function renderOverview() {
  const chips = [
    ...verdict.strengths.map((x) => `<span class="chip good">${esc(x)}</span>`),
    ...verdict.topRisks.map((x) => `<span class="chip bad">${esc(x)}</span>`),
  ].join("");

  const inner = `
    <h2>Обзор</h2>
    <p class="lead">Сводный архитектурный аудит проекта A.L.I.C.E. ${esc(meta.rev)} · ${esc(meta.date)}. Источник: ${esc(meta.source)}.</p>
    <div class="card verdict">
      <p class="headline">${esc(verdict.headline)}</p>
      <p>${esc(verdict.text)}</p>
      <div class="chips">${chips}</div>
    </div>
    <div class="grid grid-3">
      <div class="card"><h3>Крейтов (текущая)</h3><p class="mono" style="font-size:26px;margin:0">20 + daemon + electron</p><p class="hint" style="margin:4px 0 0">Целевая модель — 17 крейтов с чёткими границами.</p></div>
      <div class="card"><h3>IPC-команд</h3><p class="mono" style="font-size:26px;margin:0">34 → 52</p><p class="hint" style="margin:4px 0 0">Три рукописные копии контракта уже разъехались.</p></div>
      <div class="card"><h3>Границы доверия</h3><p class="mono" style="font-size:26px;margin:0">1 точка</p><p class="hint" style="margin:4px 0 0">Проверка только в ToolBridge, без provenance данных.</p></div>
    </div>
    <div class="grid grid-4">
      ${["P0", "P1", "P2"].map((p) => {
        const n = checklistItems.filter((i) => i.prio === p).length;
        const color = p === "P0" ? "var(--p0)" : p === "P1" ? "var(--p1)" : "var(--p2)";
        return `<div class="card" style="text-align:center"><div style="font-size:34px;font-weight:800;color:${color}">${n}</div><div class="pill ${p}">${p}</div><p class="hint" style="margin:6px 0 0">${p === "P0" ? "критично" : p === "P1" ? "важно" : "желательно"}</p></div>`;
      }).join("")}
      <div class="card" style="text-align:center;display:flex;flex-direction:column;justify-content:center;align-items:center">
        <button class="btn primary" id="go-checklist">Открыть план работ</button>
      </div>
    </div>
    <div class="card">
      <h3>Что не делать сейчас</h3>
      <ul style="margin:0;padding-left:20px">${whatNotToDo.map((x) => `<li>${esc(x)}</li>`).join("")}</ul>
    </div>`;
  const s = section("overview", inner);
  const btn = s.querySelector("#go-checklist");
  if (btn) btn.addEventListener("click", () => { activeTab = "checklist"; renderTabs(); render(); });
  return s;
}

/* ---------- Architecture ---------- */
function renderArchitecture() {
  const layers = targetCrates.map((c) => `
    <div class="arch-layer">
      <div class="crate">${esc(c.crate)}</div>
      <div class="desc">${esc(c.desc)}</div>
    </div>`).join("");

  const inv = invariants.map((i) => `
    <div class="fix P2" style="margin-bottom:8px">
      <div class="fix-head"><h3>${esc(i.rule)}</h3></div>
      <p style="margin:0;font-size:13.5px;color:var(--muted)">${esc(i.desc)}</p>
    </div>`).join("");

  const inner = `
    <h2>Целевая архитектура</h2>
    <p class="lead">Предложение структуры крейтов с чёткими границами. Курсивом в описании — ключевое правило границы. Инварианты проверяются тестом по cargo metadata, а не на словах.</p>
    <div class="grid grid-2">
      <div class="card"><h3>Слои и крейты</h3>${layers}</div>
      <div class="card"><h3>Инварианты (проверяемы)</h3>${inv}</div>
    </div>`;
  return section("architecture", inner);
}

/* ---------- Fixes ---------- */
function renderFixes() {
  const list = fixes.filter((f) => fixFilter === "ALL" || f.prio === fixFilter);

  const items = list.map((f) => `
    <div class="fix ${esc(f.prio)}">
      <div class="fix-head">
        <span class="idx">#${f.id}</span>
        <span class="pill ${esc(f.prio)}">${esc(f.prio)}</span>
        <h3>${esc(f.title)}</h3>
        <span class="area">${esc(f.area)}</span>
      </div>
      <div class="kv">
        <div class="kv-row"><b>Проблема</b><span>${esc(f.problem)}</span></div>
        <div class="kv-row"><b>Решение</b><span>${esc(f.fix)}</span></div>
        <div class="kv-row"><b>Эффект</b><span>${esc(f.effect)}</span></div>
      </div>
    </div>`).join("");

  const controls = `
    <div class="filters">
      ${["ALL", "P0", "P1", "P2"].map((p) => `<button class="fbtn ${fixFilter === p ? "active" : ""}" data-f="${p}">${p === "ALL" ? "Все" : p}</button>`).join("")}
    </div>`;

  const wrap = el(`<div><h2>Правки архитектуры</h2><p class="lead">Двенадцать изменений по убыванию влияния. Поле «порядок» из карточки — шаг в разделе «Порядок внедрения».</p></div>`);
  wrap.appendChild(el(controls));
  wrap.appendChild(el(`<div id="fix-list">${items}</div>`));

  wrap.querySelectorAll(".fbtn").forEach((b) => {
    b.addEventListener("click", () => {
      fixFilter = b.dataset.f;
      const s = document.getElementById("sec-fixes");
      const fresh = renderFixes();
      s.replaceWith(fresh);
      if (activeTab === "fixes") fresh.classList.add("active");
    });
  });

  return wrap;
}

/* ---------- Contradictions ---------- */
function renderContradictions() {
  const rows = contradictions.map((c) => `
    <tr><td>${esc(c.topic)}</td><td class="mono">${esc(c.where)}</td><td>${esc(c.why)}</td></tr>`).join("");
  const inner = `
    <h2>Противоречия документов</h2>
    <p class="lead">Расхождения, влияющие на решения: статусы удаления, гейты, схемы БД, счёт команд и коммитов. Без их устранения «единственный источник истины» не работает.</p>
    <div class="card">
      <div class="tbl-wrap"><table>
        <thead><tr><th>Тема</th><th>Где</th><th>Почему это важно</th></tr></thead>
        <tbody>${rows}</tbody>
      </table></div>
    </div>`;
  return section("contradictions", inner);
}

/* ---------- Optimizations ---------- */
function renderOptimizations() {
  const rows = optimizations.map((o) => `
    <tr><td><b>${esc(o.change)}</b></td><td>${esc(o.mechanism)}</td><td>${esc(o.effect)}</td><td>${esc(o.measure)}</td></tr>`).join("");
  const inner = `
    <h2>Оптимизации с измеримым выигрышем</h2>
    <p class="lead">Только изменения, где эффект фиксируется замером. «Изменение без измеримого выигрыша не считается прогрессом» — правило проекта соблюдено.</p>
    <div class="card">
      <div class="tbl-wrap"><table>
        <thead><tr><th>Изменение</th><th>Механизм</th><th>Эффект</th><th>Как мерить</th></tr></thead>
        <tbody>${rows}</tbody>
      </table></div>
    </div>`;
  return section("optimizations", inner);
}

/* ---------- Benchmarking ---------- */
function renderBenchmarking() {
  const cats = [...new Set(analogues.map((a) => a.category))];
  const analogueBlocks = cats.map((c) => {
    const items = analogues.filter((a) => a.category === c);
    const list = items.map((a) => `
      <div class="fix P2" style="margin-bottom:8px">
        <div class="fix-head"><h3>${esc(a.name)}</h3></div>
        <p style="margin:0 0 6px;font-size:13.5px">${esc(a.what)}</p>
        <p style="margin:0;font-size:12.5px;color:var(--muted)"><b style="color:var(--text)">Урок:</b> ${esc(a.lesson)}</p>
      </div>`).join("");
    return `<div class="card"><h3>${esc(c)}</h3>${list}</div>`;
  }).join("");

  const bpRows = bestPractices.map((b) => `
    <tr><td><b>${esc(b.practice)}</b></td><td>${esc(b.from)}</td><td>${esc(b.what)}</td><td>${esc(b.fit)}</td></tr>`).join("");

  const adopt = featuresToAdopt.map((f) => `
    <div class="fix ${esc(f.prio)}" style="margin-bottom:8px">
      <div class="fix-head"><span class="pill ${esc(f.prio)}">${esc(f.prio)}</span><h3>${esc(f.feature)}</h3><span class="area">из ${esc(f.from)}</span></div>
      <p style="margin:0;font-size:13.5px;color:var(--muted)">${esc(f.why)}</p>
    </div>`).join("");

  const inner = `
    <h2>Аналоги и лучшие практики</h2>
    <p class="lead">Что делают похожие системы (local computer-use агенты, память, оркестрация) и что из этого стоит взять в A.L.I.C.E., не меняя саму идею — локальная персональная ИИ-система, офлайн-first, честные отказы.</p>
    <div class="grid grid-2">${analogueBlocks}</div>
    <div class="card" style="margin-top:16px"><h3>Лучшие практики — и как они ложатся на A.L.I.C.E.</h3>
      <div class="tbl-wrap"><table>
        <thead><tr><th>Практика</th><th>Откуда</th><th>Суть</th><th>Применение в ALICE</th></tr></thead>
        <tbody>${bpRows}</tbody>
      </table></div>
    </div>
    <div class="card"><h3>Что взять «самого лучшего» (при сохранении идеи)</h3>${adopt}</div>`;
  return section("benchmarking", inner);
}

/* ---------- Models & Censorship ---------- */
function renderModels() {
  const optRows = modelOptimizations.map((o) => `
    <tr><td><b>${esc(o.tech)}</b></td><td>${esc(o.current)}</td><td>${esc(o.action)}</td><td>${esc(o.effect)}</td><td><span class="pill ${esc(o.prio)}">${esc(o.prio)}</span></td></tr>`).join("");

  const spec = speculativeDiagnosis.map((s) => `
    <div class="fix P1" style="margin-bottom:8px">
      <div class="fix-head"><h3>${esc(s.cause)}</h3></div>
      <p style="margin:0;font-size:13.5px;color:var(--muted)">${esc(s.detail)}</p>
    </div>`).join("");

  const approach = censorship.approaches.map((a) => `
    <div class="fix P2" style="margin-bottom:8px">
      <div class="fix-head"><h3>${esc(a.name)}</h3><span class="area">${esc(a.verdict)}</span></div>
      <p style="margin:0 0 6px;font-size:13.5px">${esc(a.what)}</p>
      <p style="margin:0;font-size:12.5px;color:var(--p1)"><b>Компромисс:</b> ${esc(a.tradeoff)}</p>
    </div>`).join("");

  const levels = censorship.policyLevels.map((l) => `
    <div class="arch-layer"><div class="crate">${esc(l.level)}</div><div class="desc">${esc(l.behavior)}</div></div>`).join("");

  const inner = `
    <h2>Модели и цензура</h2>
    <p class="lead">Оптимизация инференса под 12 ГБ VRAM и правильное решение «цензуры» — переносом решения о дозволенном из модели в политику ядра (принцип C-04, гейт Z).</p>

    <div class="card"><h3>Оптимизация моделей</h3>
      <div class="tbl-wrap"><table>
        <thead><tr><th>Техника</th><th>Сейчас</th><th>Действие</th><th>Эффект</th><th>Приоритет</th></tr></thead>
        <tbody>${optRows}</tbody>
      </table></div>
    </div>

    <div class="card"><h3>Почему speculative decoding не дал прироста (диагностика)</h3>
      <p class="hint" style="margin-top:0">Честный замер «прироста нет» — правильный. Прежде чем отказываться, проверьте четыре причины; если не чинится — выключайте и экономьте VRAM.</p>
      ${spec}
    </div>

    <div class="card verdict">
      <p class="headline">Цензура — это политика ядра, а не свойство модели</p>
      <p>${esc(censorship.reframe)}</p>
    </div>

    <div class="card"><h3>Как работают отказы и что с ними делать</h3>
      <p style="margin-top:0;color:var(--muted)">${esc(censorship.howItWorks)}</p>
      ${approach}
    </div>

    <div class="card"><h3>Рекомендуемая схема + уровни политики</h3>
      <p style="margin-top:0">${esc(censorship.recommended)}</p>
      ${levels}
    </div>`;
  return section("models", inner);
}

/* ---------- Product & Operations ---------- */
function renderProduct() {
  const items = productImprovements.map((p) => `
    <div class="fix ${esc(p.prio)}" style="margin-bottom:10px">
      <div class="fix-head">
        <span class="pill ${esc(p.prio)}">${esc(p.prio)}</span>
        <h3>${esc(p.title)}</h3>
        <span class="area">${esc(p.area)}</span>
      </div>
      <div class="kv">
        <div class="kv-row"><b>Сейчас</b><span>${esc(p.now)}</span></div>
        <div class="kv-row"><b>Действие</b><span>${esc(p.action)}</span></div>
        <div class="kv-row"><b>Эффект</b><span>${esc(p.effect)}</span></div>
      </div>
    </div>`).join("");

  const qw = quickWins.map((q) => `
    <tr><td><b>${esc(q.item)}</b></td><td>${esc(q.cost)}</td><td>${esc(q.impact)}</td></tr>`).join("");

  const inner = `
    <h2>Продукт и эксплуатация</h2>
    <p class="lead">Слой, которого в проекте почти нет: всё крутится вокруг инженерии и инференса, а для конечного пользователя почти ничего не сделано. Здесь «прокачка» даёт максимальный эффект на рубль усилий.</p>

    <div class="card"><h3>Быстрые победы (отсортированы по «эффект ÷ цена»)</h3>
      <div class="tbl-wrap"><table>
        <thead><tr><th>Действие</th><th>Цена</th><th>Эффект</th></tr></thead>
        <tbody>${qw}</tbody>
      </table></div>
    </div>

    <div class="card"><h3>Полный список улучшений</h3>${items}</div>`;
  return section("product", inner);
}

/* ---------- UI ---------- */
function renderUi() {
  const principles = uiPrinciples.map((p) => `<span class="chip good">${esc(p)}</span>`).join("");

  const qw = uiQuickWins.map((q) => `
    <tr><td><b>${esc(q.item)}</b></td><td>${esc(q.cost)}</td><td>${esc(q.impact)}</td></tr>`).join("");

  const items = uiImprovements.map((p) => `
    <div class="fix ${esc(p.prio)}" style="margin-bottom:10px">
      <div class="fix-head">
        <span class="pill ${esc(p.prio)}">${esc(p.prio)}</span>
        <h3>${esc(p.title)}</h3>
        <span class="area">${esc(p.area)}</span>
      </div>
      <div class="kv">
        <div class="kv-row"><b>Сейчас</b><span>${esc(p.now)}</span></div>
        <div class="kv-row"><b>Предложение</b><span>${esc(p.action)}</span></div>
        <div class="kv-row"><b>Эффект</b><span>${esc(p.effect)}</span></div>
      </div>
    </div>`).join("");

  const inner = `
    <h2>Интерфейс</h2>
    <p class="lead">Улучшения UX-слоя. Логотип, фирменный фиолетовый и концепт Command Center не затрагиваются — меняется только понятность, состояния, доступность и скорость.</p>
    <div class="card" style="margin-bottom:12px"><h3>Что сохраняется</h3><div class="chips">${principles}</div></div>

    <div class="card"><h3>Быстрые победы интерфейса</h3>
      <div class="tbl-wrap"><table>
        <thead><tr><th>Действие</th><th>Цена</th><th>Эффект</th></tr></thead>
        <tbody>${qw}</tbody>
      </table></div>
    </div>

    <div class="card"><h3>Полный список улучшений</h3>${items}</div>`;
  return section("ui", inner);
}

/* ---------- Future ideas ---------- */
function renderFuture() {
  const items = futureIdeas.map((f) => `
    <div class="fix ${esc(f.prio)}" style="margin-bottom:10px">
      <div class="fix-head">
        <span class="pill ${esc(f.prio)}">${esc(f.prio)}</span>
        <h3>${esc(f.title)}</h3>
        <span class="area">${esc(f.effort)}</span>
      </div>
      <div class="kv">
        <div class="kv-row"><b>Проблема</b><span>${esc(f.problem)}</span></div>
        <div class="kv-row"><b>Идея</b><span>${esc(f.idea)}</span></div>
        <div class="kv-row"><b>Эффект</b><span>${esc(f.effect)}</span></div>
      </div>
    </div>`).join("");

  const inner = `
    <h2>Новые реализуемые идеи</h2>
    <p class="lead">Идеи, которых не было в предыдущих разделах. Каждая опирается на то, что в проекте уже есть (partial у Vosk, FTS5+hashing, один планировщик, DPAPI, llama.cpp), поэтому это не «фантазии», а конкретные доработки с оценкой усилий.</p>
    <div class="card">${items}</div>`;
  return section("future", inner);
}

/* ---------- Knowledge Graph ---------- */
function renderKnowledgeGraph() {
  const schema = knowledgeGraph.schema.map((s) => `
    <div class="card">
      <h3>${esc(s.title)}</h3>
      <pre class="code">${esc(s.sql)}</pre>
      <p class="hint" style="margin:8px 0 0">${esc(s.note)}</p>
    </div>`).join("");

  const extraction = knowledgeGraph.extraction.map((e) => `
    <tr><td><b>${esc(e.tier)}</b><br><span class="hint">${esc(e.cost)}</span></td><td>${esc(e.how)}</td><td class="mono">${esc(e.example)}</td></tr>`).join("");

  const querying = knowledgeGraph.querying.map((q) => `
    <tr><td><b>${esc(q.type)}</b></td><td class="mono">${esc(q.q)}</td><td>${esc(q.how)}</td></tr>`).join("");

  const integration = knowledgeGraph.integration.map((i) => `
    <div class="arch-layer"><div class="crate">${esc(i.step)}</div><div class="desc">${esc(i.detail)}</div></div>`).join("");

  const validation = knowledgeGraph.validation.map((v) => `
    <div class="fix P1" style="margin-bottom:8px">
      <div class="fix-head"><h3>${esc(v.metric)}</h3></div>
      <p style="margin:0;font-size:13.5px;color:var(--muted)">${esc(v.detail)}</p>
    </div>`).join("");

  const limitations = knowledgeGraph.limitations.map((l) => `<li>${esc(l)}</li>`).join("");

  const inner = `
    <h2>Граф знаний (GraphRAG-lite)</h2>
    <p class="lead">${esc(knowledgeGraph.goal)}</p>
    <div class="card verdict"><p class="headline" style="margin:0 0 6px">Что это и что это не</p><p style="margin:0;color:#dcd6f4">${esc(knowledgeGraph.scope)}</p></div>

    <h3 style="margin:18px 0 10px">1. Схема БД (миграция v9)</h3>
    <div class="grid grid-2">${schema}</div>

    <div class="card" style="margin-top:14px"><h3>2. Извлечение сущностей и связей (3 уровня)</h3>
      <div class="tbl-wrap"><table>
        <thead><tr><th>Уровень</th><th>Как</th><th>Пример</th></tr></thead>
        <tbody>${extraction}</tbody>
      </table></div>
    </div>

    <div class="card"><h3>3. Ответы на вопросы-отношения</h3>
      <div class="tbl-wrap"><table>
        <thead><tr><th>Тип</th><th>Вопрос</th><th>Как</th></tr></thead>
        <tbody>${querying}</tbody>
      </table></div>
    </div>

    <div class="card"><h3>4. Интеграция с текущей схемой v8</h3>${integration}</div>
    <div class="card"><h3>5. Миграция</h3><p style="margin:0">${esc(knowledgeGraph.migration)}</p></div>
    <div class="card"><h3>6. Как проверять</h3>${validation}</div>
    <div class="card"><h3>7. Честные ограничения</h3><ul style="margin:0;padding-left:20px">${limitations}</ul></div>`;
  return section("kgraph", inner);
}

/* ---------- Deep specs ---------- */
function flowHtml(flow) {
  return flow.map((f) => `
    <div class="step">
      <h3>${esc(f.what)}</h3>
      <p class="hint" style="margin:0">шаг ${f.step}</p>
    </div>`).join("");
}

function renderSpecs() {
  const { asr, matcher, encryption } = deepSpecs;

  const asrBlock = `
    <div class="card">
      <div class="fix-head" style="margin-bottom:10px"><span class="pill ${asr.prio}">${asr.prio}</span><h3 style="margin:0">${esc(asr.title)}</h3><span class="area">${asr.effort}</span></div>
      <p style="margin:0 0 10px">${esc(asr.goal)}</p>
      <p style="margin:0 0 8px"><b>Сейчас:</b> ${esc(asr.now)}</p>
      <div class="steps" style="margin-top:10px">${flowHtml(asr.flow)}</div>
      <h4 style="margin:16px 0 8px">Контракт события</h4>
      <pre class="code">${esc(asr.schema)}</pre>
      <h4 style="margin:16px 0 8px">Отмена спекулятивного запуска</h4>
      <p style="margin:0;font-size:13.5px">${esc(asr.cancel)}</p>
      <h4 style="margin:16px 0 8px">Безопасность</h4>
      <p style="margin:0;font-size:13.5px">${esc(asr.guard)}</p>
    </div>`;

  const matcherRules = matcher.rules.map((r) => `
    <tr><td class="mono">${esc(r.pattern)}</td><td class="mono">${esc(r.action)}</td><td>${esc(r.reversible)}</td></tr>`).join("");

  const matcherBlock = `
    <div class="card">
      <div class="fix-head" style="margin-bottom:10px"><span class="pill ${matcher.prio}">${matcher.prio}</span><h3 style="margin:0">${esc(matcher.title)}</h3><span class="area">${matcher.effort}</span></div>
      <p style="margin:0 0 10px">${esc(matcher.goal)}</p>
      <p style="margin:0 0 8px"><b>Скоуп:</b> ${esc(matcher.scope)}</p>
      <div class="tbl-wrap"><table>
        <thead><tr><th>Паттерн</th><th>Действие</th><th>Обратимо</th></tr></thead>
        <tbody>${matcherRules}</tbody>
      </table></div>
      <h4 style="margin:16px 0 8px">Как и безопасность</h4>
      <p style="margin:0 0 8px;font-size:13.5px">${esc(matcher.how)}</p>
      <p style="margin:0 0 8px;font-size:13.5px">${esc(matcher.safety)}</p>
      <p style="margin:0;font-size:13.5px">${esc(matcher.tuning)}</p>
    </div>`;

  const encFlow = encryption.flow.map((f) => `
    <div class="step"><h3>${esc(f.what)}</h3><p class="hint" style="margin:0">шаг ${f.step}</p></div>`).join("");
  const encTrades = encryption.tradeoffs.map((t) => `<li>${esc(t)}</li>`).join("");

  const encBlock = `
    <div class="card">
      <div class="fix-head" style="margin-bottom:10px"><span class="pill ${encryption.prio}">${encryption.prio}</span><h3 style="margin:0">${esc(encryption.title)}</h3><span class="area">${encryption.effort}</span></div>
      <p style="margin:0 0 10px">${esc(encryption.goal)}</p>
      <p style="margin:0 0 8px"><b>Стек:</b> ${esc(encryption.stack)}</p>
      <div class="steps" style="margin-top:10px">${encFlow}</div>
      <h4 style="margin:16px 0 8px">Миграция существующей БД</h4>
      <p style="margin:0;font-size:13.5px">${esc(encryption.migration)}</p>
      <h4 style="margin:16px 0 8px">Компромиссы</h4>
      <ul style="margin:0;padding-left:20px">${encTrades}</ul>
    </div>`;

  const inner = `
    <h2>Три спецификации</h2>
    <p class="lead">Детальные планы внедрения. Ключевое ограничение: <b>основная модель остаётся Qwen3.5-9B</b> (загружена всегда, CUDA). Матчер не заменяет модель, а снимает только ультра-рутинные команды.</p>
    <div class="card verdict"><p style="margin:0;color:#dcd6f4">${esc(deepSpecs.constraint)}</p></div>
    ${asrBlock}
    ${matcherBlock}
    ${encBlock}`;
  return section("specs", inner);
}

/* ---------- Full architecture ---------- */
function renderFullArchitecture() {
  const fa = fullArchitecture;

  const principles = fa.principles.map((p) => `<span class="chip good">${esc(p)}</span>`).join("");

  const processes = fa.processes.map((p) => `
    <tr><td class="mono"><b>${esc(p.name)}</b></td><td>${esc(p.role)}</td><td>${esc(p.lifecycle)}</td><td>${esc(p.failure)}</td></tr>`).join("");

  const flows = fa.dataFlows.map((d) => `
    <div class="arch-layer">
      <div class="crate" style="min-width:150px">${esc(d.name)}</div>
      <div class="desc">${esc(d.path)}<br><span class="hint">${esc(d.latency)}</span></div>
    </div>`).join("");

  const storage = fa.storage.map((s) => `
    <tr><td class="mono">${esc(s.path)}</td><td>${esc(s.content)}</td><td>${esc(s.security)}</td></tr>`).join("");

  const failures = fa.failureModel.map((f) => `
    <tr><td><b>${esc(f.failure)}</b></td><td>${esc(f.detect)}</td><td>${esc(f.reaction)}</td></tr>`).join("");

  const zones = fa.securityBoundaries.map((z) => `
    <tr><td class="mono"><b>${esc(z.zone)}</b></td><td>${esc(z.what)}</td><td>${esc(z.note)}</td></tr>`).join("");

  const inner = `
    <h2>Полная архитектура (runtime view)</h2>
    <p class="lead">${esc(fa.intro)}</p>
    <div class="card" style="margin-bottom:12px"><h3>Принципы</h3><div class="chips">${principles}</div></div>

    <div class="card"><h3>Топология процессов</h3>
      <div class="tbl-wrap"><table>
        <thead><tr><th>Процесс</th><th>Роль</th><th>Жизненный цикл</th><th>Отказ</th></tr></thead>
        <tbody>${processes}</tbody>
      </table></div>
    </div>

    <div class="grid grid-2">
      <div class="card"><h3>Потоки данных</h3>${flows}</div>
      <div class="card"><h3>Модель отказов</h3>
        <div class="tbl-wrap"><table>
          <thead><tr><th>Сбой</th><th>Детект</th><th>Реакция</th></tr></thead>
          <tbody>${failures}</tbody>
        </table></div>
      </div>
    </div>

    <div class="card" style="margin-top:14px"><h3>Хранилище</h3>
      <div class="tbl-wrap"><table>
        <thead><tr><th>Путь</th><th>Содержимое</th><th>Безопасность</th></tr></thead>
        <tbody>${storage}</tbody>
      </table></div>
    </div>

    <div class="card"><h3>Границы безопасности (зоны доверия)</h3>
      <div class="tbl-wrap"><table>
        <thead><tr><th>Зона</th><th>Доступ</th><th>Примечание</th></tr></thead>
        <tbody>${zones}</tbody>
      </table></div>
    </div>`;
  return section("fullarch", inner);
}

/* ---------- Core diagnosis ---------- */
function renderCore() {
  const cd = coreDiagnosis;
  const evidence = cd.evidence.map((e) => {
    const good = e.verdict === "хорошо";
    return `<tr><td>${esc(e.metric)}</td><td class="mono">${esc(e.value)}</td><td><span class="chip ${good ? "good" : "bad"}">${esc(e.verdict)}</span></td></tr>`;
  }).join("");

  const touch = cd.touch.map((t) => `
    <div class="fix P0" style="margin-bottom:8px">
      <div class="fix-head"><h3 style="font-size:14px">${esc(t.what)}</h3></div>
      <p style="margin:0;font-size:13px;color:var(--muted)">${esc(t.why)}</p>
    </div>`).join("");

  const dont = cd.dontTouch.map((d) => `<li>${esc(d)}</li>`).join("");

  const inner = `
    <h2>Диагностика ядра</h2>
    <p class="lead">Честный ответ на вопрос «не упирается ли проект в ядро?» — нет. Упирается в периферию, контракт, безопасность и продукт.</p>

    <div class="card verdict"><p class="headline" style="margin:0 0 6px">Вердикт</p><p style="margin:0;color:#dcd6f4">${esc(cd.verdict)}</p></div>

    <div class="card"><h3>Замеры: где хорошо, где узко</h3>
      <div class="tbl-wrap"><table>
        <thead><tr><th>Метрика</th><th>Значение</th><th>Вердикт</th></tr></thead>
        <tbody>${evidence}</tbody>
      </table></div>
    </div>

    <div class="grid grid-2">
      <div class="card"><h3>В ядре трогать (точечно, с откатом)</h3>${touch}</div>
      <div class="card"><h3>Не трогать</h3><ul style="margin:0;padding-left:20px">${dont}</ul>
        <p style="margin:14px 0 0;font-size:13px">${esc(cd.whyNotRewrite)}</p>
      </div>
    </div>

    <div class="card"><h3>Аналогия</h3><p style="margin:0;font-style:italic">${esc(cd.analogy)}</p></div>`;
  return section("core", inner);
}

/* ---------- Deep optimization ---------- */
function renderDeepOpt() {
  const d = deepOptimizations;
  const star = d.star;

  const cats = d.categories.map((c) => {
    const items = c.items.map((i) => `
      <div class="fix P2" style="margin-bottom:8px">
        <div class="fix-head"><h3 style="font-size:14px">${esc(i.title)}</h3></div>
        <p style="margin:0 0 3px;font-size:13px">${esc(i.what)}</p>
        <p style="margin:0;font-size:12.5px;color:var(--ok)"><b>Выигрыш:</b> ${esc(i.impact)}</p>
      </div>`).join("");
    return `<div class="card"><h3>${esc(c.name)}</h3>${items}</div>`;
  }).join("");

  const inner = `
    <h2>Глубокая оптимизация</h2>
    <p class="lead">${esc(d.intro)}</p>

    <div class="card verdict">
      <div class="fix-head" style="margin-bottom:10px"><span class="pill ${star.prio}">${star.prio}</span><h3 style="margin:0">${esc(star.title)}</h3><span class="area" style="color:#dcd6f4">${esc(star.effort)}</span></div>
      <p style="margin:0 0 8px;color:#dcd6f4"><b>Проблема:</b> ${esc(star.problem)}</p>
      <p style="margin:0 0 8px;color:#dcd6f4"><b>Решение:</b> ${esc(star.fix)}</p>
      <p style="margin:0;color:#dcd6f4"><b>Эффект:</b> ${esc(star.effect)}</p>
    </div>

    <div class="grid grid-2">${cats}</div>`;
  return section("deepopt", inner);
}

/* ---------- Master plan v2 ---------- */
function renderMasterPlan() {
  const wrap = el(`<div>
    <h2>Мастер-план v2</h2>
    <p class="lead">Единый согласованный документ: сводит все выводы и устраняет найденные противоречия. Скачайте как .md для репозитория.</p>
    <div class="btns" style="margin-bottom:14px">
      <button class="btn primary" id="dl-masterplan">Скачать MASTER_PLAN.md</button>
      <button class="btn" id="copy-masterplan">Копировать</button>
    </div>
    <div class="card"><pre class="code" id="mp-text" style="white-space:pre-wrap">${esc(masterPlanMd)}</pre></div>
  </div>`);

  wrap.querySelector("#dl-masterplan").addEventListener("click", () => {
    download("MASTER_PLAN.md", masterPlanMd, "text/markdown;charset=utf-8");
  });
  wrap.querySelector("#copy-masterplan").addEventListener("click", async () => {
    try {
      await navigator.clipboard.writeText(masterPlanMd);
      const b = wrap.querySelector("#copy-masterplan");
      const old = b.textContent;
      b.textContent = "Скопировано ✓";
      setTimeout(() => { b.textContent = old; }, 1500);
    } catch (e) {
      alert("Копирование недоступно в этой песочнице — используйте «Скачать».");
    }
  });
  return wrap;
}

/* ---------- Detailed plan ---------- */
function renderDetailedPlan() {
  const phases = detailedPlan.phases.map((ph) => {
    const tasks = ph.tasks.map((t) => `
      <div class="fix P2" style="margin-bottom:8px">
        <div class="fix-head"><h3 style="font-size:14px">${esc(t.title)}</h3><span class="area">${esc(t.est)}</span></div>
        <p style="margin:0 0 4px;font-size:13px">${esc(t.desc)}</p>
        ${t.deps.length ? `<p style="margin:0;font-size:12px;color:var(--p1)">Зависит от: ${t.deps.map(esc).join(", ")}</p>` : ""}
      </div>`).join("");
    return `
      <div class="card" style="margin-bottom:14px">
        <h3>${esc(ph.name)}</h3>
        <p style="margin:0 0 6px;font-size:13.5px">${esc(ph.goal)}</p>
        <p style="margin:0 0 10px;font-size:12.5px;color:var(--ok)"><b>Выход:</b> ${esc(ph.exit)}</p>
        ${tasks}
      </div>`;
  }).join("");

  const inner = `
    <h2>Наиподробнейший план</h2>
    <p class="lead">${esc(detailedPlan.intro)}</p>
    ${phases}`;
  return section("detailed", inner);
}

/* ---------- PC Complex ---------- */
function renderPcComplex() {
  const pillars = pcComplex.pillars.map((p) => `
    <div class="card">
      <h3>${esc(p.pillar)}</h3>
      <p style="margin:0 0 4px;font-size:13.5px">${esc(p.what)}</p>
      <p style="margin:0;font-size:12.5px;color:var(--muted)">${esc(p.note)}</p>
    </div>`).join("");

  const cats = [...new Set(pcComplex.ideas.map((i) => i.category))];
  const ideaBlocks = cats.map((c) => {
    const items = pcComplex.ideas.filter((i) => i.category === c);
    const list = items.map((i) => `
      <div class="fix ${esc(i.prio)}" style="margin-bottom:8px">
        <div class="fix-head"><span class="pill ${esc(i.prio)}">${esc(i.prio)}</span><h3 style="font-size:14px">${esc(i.title)}</h3><span class="area">${esc(i.effort)}</span></div>
        <p style="margin:0 0 4px;font-size:13px">${esc(i.what)}</p>
        <p style="margin:0;font-size:12.5px;color:var(--ok)"><b>Ценность:</b> ${esc(i.value)}</p>
      </div>`).join("");
    return `<div class="card"><h3>${esc(c)}</h3>${list}</div>`;
  }).join("");

  const inner = `
    <h2>Комплекс управления ПК и не только</h2>
    <p class="lead">${esc(pcComplex.intro)}</p>
    <div class="grid grid-3" style="margin-bottom:16px">${pillars}</div>
    <div class="grid grid-2">${ideaBlocks}</div>`;
  return section("complex", inner);
}

/* ---------- Checklist ---------- */
function checklistStats(items) {
  const total = items.length;
  const done = items.filter((i) => checklistDone.has(i.id)).length;
  return { total, done };
}
function progressHtml(done, total) {
  const pct = total ? Math.round((done / total) * 100) : 0;
  return `<div class="progress"><div class="progress-bar" style="width:${pct}%"></div></div><span class="hint" style="white-space:nowrap">${done}/${total} · ${pct}%</span>`;
}

function renderChecklist() {
  const filtered = checklistItems.filter((i) => checklistFilter === "ALL" || i.prio === checklistFilter);

  const all = checklistStats(checklistItems);
  const p0 = checklistStats(checklistItems.filter((i) => i.prio === "P0"));
  const p1 = checklistStats(checklistItems.filter((i) => i.prio === "P1"));
  const p2 = checklistStats(checklistItems.filter((i) => i.prio === "P2"));

  const groupBlocks = checklistGroups.map((g) => {
    const gi = filtered.filter((i) => i.group === g);
    if (!gi.length) return "";
    const rows = gi.map((i) => {
      const checked = checklistDone.has(i.id) ? "checked" : "";
      const cls = checklistDone.has(i.id) ? "done" : "";
      return `
        <label class="check-row ${cls}">
          <input type="checkbox" ${checked} data-id="${esc(i.id)}" />
          <span class="pill ${esc(i.prio)}">${esc(i.prio)}</span>
          <span class="check-title">${esc(i.title)}</span>
          <span class="check-detail">${esc(i.detail)}</span>
        </label>`;
    }).join("");
    return `<div class="card"><h3>${esc(g)}</h3><div class="check-list">${rows}</div></div>`;
  }).join("");

  const controls = `
    <div class="filters">
      ${["ALL", "P0", "P1", "P2"].map((p) => `<button class="fbtn ${checklistFilter === p ? "active" : ""}" data-f="${p}">${p === "ALL" ? "Все" : p}</button>`).join("")}
      <button class="fbtn" data-f="RESET" title="Сбросить отметки">Сбросить</button>
    </div>`;

  const summary = `
    <div class="card">
      <h3>Прогресс внедрения</h3>
      <div class="kv">
        <div class="kv-row"><b>Всего</b><span class="prog-line">${progressHtml(all.done, all.total)}</span></div>
        <div class="kv-row"><b>P0 (критично)</b><span class="prog-line">${progressHtml(p0.done, p0.total)}</span></div>
        <div class="kv-row"><b>P1 (важно)</b><span class="prog-line">${progressHtml(p1.done, p1.total)}</span></div>
        <div class="kv-row"><b>P2 (желательно)</b><span class="prog-line">${progressHtml(p2.done, p2.total)}</span></div>
      </div>
      <p class="hint" style="margin:10px 0 0">Отметки живут в памяти вкладки (localStorage в песочнице недоступен). Экспортируйте JSON, чтобы сохранить прогресс.</p>
    </div>`;

  const wrap = el(`<div><h2>План работ</h2><p class="lead">Единый трекер всех улучшений из разделов «Правки», «Модели», «Продукт», «Интерфейс» и «Фичи». Отмечайте сделанное — прогресс считается по каждому приоритету.</p></div>`);
  wrap.appendChild(el(controls));
  wrap.appendChild(el(summary));
  wrap.appendChild(el(`<div class="grid grid-2" id="check-groups">${groupBlocks}</div>`));

  wrap.querySelectorAll(".fbtn").forEach((b) => {
    b.addEventListener("click", () => {
      if (b.dataset.f === "RESET") { checklistDone = new Set(); checklistFilter = "ALL"; }
      else checklistFilter = b.dataset.f;
      const s = document.getElementById("sec-checklist");
      const fresh = renderChecklist();
      s.replaceWith(fresh);
      if (activeTab === "checklist") fresh.classList.add("active");
    });
  });
  wrap.querySelectorAll('input[type="checkbox"]').forEach((cb) => {
    cb.addEventListener("change", () => {
      if (cb.checked) checklistDone.add(cb.dataset.id);
      else checklistDone.delete(cb.dataset.id);
      const s = document.getElementById("sec-checklist");
      const fresh = renderChecklist();
      s.replaceWith(fresh);
      if (activeTab === "checklist") fresh.classList.add("active");
    });
  });

  return wrap;
}

/* ---------- Roadmap ---------- */
function renderRoadmap() {
  const steps = roadmap.map((r) => `
    <div class="step">
      <h3>${esc(r.title)}</h3>
      <p>${esc(r.desc)}</p>
      ${r.depends.length ? `<div class="dep">Зависит от шагов: ${r.depends.join(", ")}</div>` : ""}
    </div>`).join("");
  const inner = `
    <h2>Порядок внедрения</h2>
    <p class="lead">Обратимые пакеты: каждый оставляет проект собираемым и проверяемым. Первые два — дешёвые и снимают главный источник расхождений; третий — самая ценная правка по риску.</p>
    <div class="steps">${steps}</div>`;
  return section("roadmap", inner);
}

function render() {
  app.innerHTML = "";
  app.appendChild(renderOverview());
  app.appendChild(renderArchitecture());
  app.appendChild(renderFixes());
  app.appendChild(renderContradictions());
  app.appendChild(renderOptimizations());
  app.appendChild(renderBenchmarking());
  app.appendChild(renderModels());
  app.appendChild(renderProduct());
  app.appendChild(renderUi());
  app.appendChild(renderFuture());
  app.appendChild(renderKnowledgeGraph());
  app.appendChild(renderSpecs());
  app.appendChild(renderFullArchitecture());
  app.appendChild(renderCore());
  app.appendChild(renderDeepOpt());
  app.appendChild(renderDetailedPlan());
  app.appendChild(renderPcComplex());
  app.appendChild(renderChecklist());
  app.appendChild(renderRoadmap());
  window.scrollTo({ top: 0 });
}

/* ---------- Export ---------- */
function csvCell(v) {
  v = String(v ?? "");
  if (/[",\n]/.test(v)) v = '"' + v.replace(/"/g, '""') + '"';
  return v;
}
function toCsv(rows) {
  return rows.map((r) => r.map(csvCell).join(",")).join("\r\n");
}
function download(name, content, mime) {
  const blob = new Blob([content], { type: mime });
  const a = document.createElement("a");
  a.href = URL.createObjectURL(blob);
  a.download = name;
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(a.href), 2000);
}

document.getElementById("export-json").addEventListener("click", () => {
  const payload = { meta, verdict, targetCrates, invariants, fixes, contradictions, optimizations, roadmap, whatNotToDo, analogues, bestPractices, featuresToAdopt, modelOptimizations, speculativeDiagnosis, censorship, productImprovements, quickWins, uiPrinciples, uiImprovements, uiQuickWins, futureIdeas, knowledgeGraph, deepSpecs, fullArchitecture, coreDiagnosis, deepOptimizations, detailedPlan, pcComplex, checklist: checklistItems.map((i) => ({ id: i.id, group: i.group, prio: i.prio, title: i.title, detail: i.detail, done: checklistDone.has(i.id) })) };
  download("alice-architecture-audit.json", JSON.stringify(payload, null, 2), "application/json");
});

document.getElementById("export-csv").addEventListener("click", () => {
  const header = ["type", "prio", "area", "title", "detail"];
  const rows = [header];
  for (const f of fixes) rows.push(["fix", f.prio, f.area, f.title, "Проблема: " + f.problem + " | Решение: " + f.fix + " | Эффект: " + f.effect]);
  for (const c of contradictions) rows.push(["contradiction", "", c.topic, c.where, c.why]);
  for (const o of optimizations) rows.push(["optimization", "", o.change, o.mechanism, "Эффект: " + o.effect + " | Мерить: " + o.measure]);
  for (const f of futureIdeas) rows.push(["idea", f.prio, "Новые идеи", f.title, "Проблема: " + f.problem + " | Идея: " + f.idea + " | Эффект: " + f.effect + " | Усилия: " + f.effort]);
  for (const ph of detailedPlan.phases) for (const t of ph.tasks) rows.push(["plan-task", ph.name, t.title, t.est, t.desc + (t.deps.length ? " | deps: " + t.deps.join(",") : "")]);
  for (const i of pcComplex.ideas) rows.push(["pc-idea", i.prio, i.category, i.title, i.what + " | Ценность: " + i.value + " | Усилия: " + i.effort]);
  for (const i of checklistItems) rows.push(["action", i.prio, i.group, i.title, i.detail + (checklistDone.has(i.id) ? " | DONE" : "")]);
  download("alice-architecture-audit.csv", "\ufeff" + toCsv(rows), "text/csv;charset=utf-8");
});

renderTabs();
render();
