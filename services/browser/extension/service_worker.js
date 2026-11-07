"use strict";

const BRIDGE = "http://127.0.0.1:43444";
const TOKEN = "1c7f4cd82e37b04a6e85acba4624890b";
const MAX_TEXT = 12000;
const MAX_LINKS = 100;
let polling = false;

function wait(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

function bridgeUrl(path) {
  return `${BRIDGE}${path}?token=${encodeURIComponent(TOKEN)}`;
}

async function activeTab() {
  const [tab] = await chrome.tabs.query({ active: true, lastFocusedWindow: true });
  if (!tab || typeof tab.id !== "number") {
    throw new Error("В текущем окне Chrome нет активной вкладки.");
  }
  return tab;
}

async function state(tab) {
  const current = await chrome.tabs.get(tab.id);
  return { url: current.url || "", title: current.title || "" };
}

// Дождаться конца загрузки вкладки.
//
// Раньше здесь стоял `chrome.tabs.get` сразу после подписки: если текущая
// страница уже была загружена, ожидание завершалось мгновенно — до того, как
// навигация начнётся. Живой прогон 2026-11-03: `open https://bongacams.com/`
// возвращал «Открыто: <страница поиска>» через 113 мс, и IXI докладывала,
// что открыла поиск, хотя вкладка уходила на сайт. Теперь «загружено» — это
// наблюдённый переход в loading и затем complete, а не состояние до вызова.
async function waitForLoad(tabId, timeoutMs = 20000) {
  const started = Date.now();
  let sawLoading = false;
  while (Date.now() - started < timeoutMs) {
    await wait(150);
    let tab;
    try {
      tab = await chrome.tabs.get(tabId);
    } catch {
      throw new Error("Вкладка закрылась до окончания загрузки.");
    }
    if (tab.status === "loading") {
      sawLoading = true;
      continue;
    }
    // Быстрый ответ из кэша может не показать loading вовсе: после секунды
    // ожидания считаем complete достаточным, иначе ждали бы тайм-аут зря.
    if (tab.status === "complete" && (sawLoading || Date.now() - started > 1000)) {
      return tab;
    }
  }
  throw new Error("Страница не загрузилась за 20 секунд.");
}

async function navigate(tab, url) {
  if (!/^https?:\/\//i.test(url)) {
    throw new Error("Разрешены только адреса http:// и https://.");
  }
  await focusWindow(tab);
  const before = await state(tab);
  await chrome.tabs.update(tab.id, { url });
  const started = Date.now();
  let sawLoading = false;
  while (Date.now() - started < 20000) {
    await wait(150);
    let current;
    try {
      current = await chrome.tabs.get(tab.id);
    } catch {
      throw new Error("Вкладка закрылась до загрузки страницы.");
    }
    if (current.status === "loading") {
      sawLoading = true;
      continue;
    }
    if (current.status !== "complete") continue;
    const moved = (current.url || "") !== before.url;
    // Тот же адрес (открытие текущей страницы) не даёт смены URL: принимаем
    // complete после короткой паузы, а не ждём полный тайм-аут.
    if (sawLoading || moved || Date.now() - started > 1500) {
      return { url: current.url || "", title: current.title || "" };
    }
  }
  throw new Error(`Страница ${url} не загрузилась за 20 секунд.`);
}

// Работа должна быть видна: свёрнутое или заслонённое окно выглядит как
// «ничего не произошло». Разворачиваем и поднимаем окно с вкладкой IXI.
async function focusWindow(tab) {
  if (typeof tab.windowId !== "number") return;
  try {
    await chrome.windows.update(tab.windowId, { state: "maximized", focused: true });
  } catch {
    // Окно могло закрыться между опросом и командой — не повод рвать действие.
    try {
      await chrome.windows.update(tab.windowId, { focused: true });
    } catch {
      /* окна уже нет */
    }
  }
}

async function inject(tab, func, args = []) {
  const results = await chrome.scripting.executeScript({
    target: { tabId: tab.id },
    func,
    args,
  });
  if (!results.length) throw new Error("Chrome не вернул результат выполнения на странице.");
  return results[0].result;
}

async function waitForResults(tab, selector, timeoutMs = 12000) {
  // Яндекс после загрузки сам меняет адрес и перерисовывает выдачу: сразу
  // после navigate разметки ещё нет, а контекст может смениться на середине.
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      const count = await inject(tab, (selector) => document.querySelectorAll(selector).length, [selector]);
      if (count > 0) return true;
    } catch {
      // страница перерисовывается — пробуем ещё раз.
    }
    await wait(400);
  }
  return false;
}

// Ограничение поисковика, а не пустая выдача. Принять 429/капчу за
// «ничего не найдено» — соврать, что сайта нет.
function isBlockedText(title, body) {
  const text = `${title || ""}\n${body || ""}`.toLocaleLowerCase();
  if ((title || "").trim() === "429") return true;
  return /smartcaptcha|captcha|вы не робот|подтвердите, что запросы|очень похоже, что запросы|unusual traffic|confirm you are human|too many requests|access denied|код 429|запросы с вашего ip/i.test(text);
}

async function yandexHits(tab, limit) {
  return inject(tab, (limit) => {
    const items = Array.from(document.querySelectorAll("li.serp-item"));
    const seen = new Set();
    const found = [];
    for (const item of items) {
      const titleEl = item.querySelector("a.OrganicTitle-Link, a.OrganicTitle");
      if (!titleEl) continue;
      const title = (titleEl.innerText || titleEl.textContent || "").trim();
      if (!title) continue;
      let url = titleEl.href || "";
      // Рекламная карточка ведёт через счётчик yabs.yandex.ru: настоящий
      // адрес лежит в строке пути «домен›путь». Путь в строке — витринный
      // текст, а не URL: с пробелами он не открывается, поэтому в таком
      // случае остаётся домен.
      if (/^https?:\/\/(yabs\.)?yandex\.ru\//i.test(url)) {
        const pathEl = item.querySelector(".Organic-Path, .Path-Item");
        const parts = (pathEl?.innerText || pathEl?.textContent || "")
          .split("›")
          .map((part) => part.trim().replace(/…+$/, ""))
          .filter(Boolean);
        if (!parts.length) continue;
        const tail = parts.slice(1).join("/");
        const usable = tail && !/\s/.test(tail) ? "/" + tail : "";
        url = `https://${parts[0]}${usable}`;
      }
      if (!/^https?:\/\//i.test(url)) continue;
      if (seen.has(url)) continue;
      seen.add(url);
      const snippetEl = item.querySelector(".OrganicTextContentSpan, .TextContainer");
      const snippet = (snippetEl?.innerText || "").trim().replace(/^(Промо|Реклама)\s*/i, "");
      found.push({ title, url, snippet });
      if (found.length >= limit) break;
    }
    return found;
  }, [limit]);
}

async function duckHits(tab, limit) {
  return inject(tab, (limit) => {
    // В HTML-выдаче DuckDuckGo ссылки идут через редирект
    // `duckduckgo.com/l/?uddg=…`: без раскрытия параметра открылся бы
    // переходник поисковика.
    const decode = (href) => {
      try {
        let url = new URL(href, location.href);
        if (url.hostname.endsWith("duckduckgo.com") && url.pathname.startsWith("/l/")) {
          const target = url.searchParams.get("uddg");
          if (target) url = new URL(target);
        }
        return /^https?:\/\//i.test(url.href) && !url.hostname.endsWith("duckduckgo.com")
          ? url.href
          : "";
      } catch {
        return "";
      }
    };
    const items = Array.from(document.querySelectorAll(".result:not(.result--ad)"));
    const seen = new Set();
    const found = [];
    for (const item of items) {
      const link = item.querySelector("a.result__a");
      if (!link) continue;
      const title = (link.innerText || link.textContent || "").trim();
      const url = decode(link.href || "");
      if (!title || !url || seen.has(url)) continue;
      seen.add(url);
      const snippetEl = item.querySelector(".result__snippet");
      found.push({
        title,
        url,
        snippet: (snippetEl?.innerText || snippetEl?.textContent || "").trim(),
      });
      if (found.length >= limit) break;
    }
    return found;
  }, [limit]);
}

// Латинская запись русского названия: DuckDuckGo плохо понимает
// кириллические бренды, а по «bonga kams» находит настоящий сайт вместо клона.
const TRANSLIT = {
  а: "a", б: "b", в: "v", г: "g", д: "d", е: "e", ё: "e", ж: "zh", з: "z",
  и: "i", й: "i", к: "k", л: "l", м: "m", н: "n", о: "o", п: "p", р: "r",
  с: "s", т: "t", у: "u", ф: "f", х: "kh", ц: "ts", ч: "ch", ш: "sh",
  щ: "sch", ъ: "", ы: "y", ь: "", э: "e", ю: "yu", я: "ya",
};

function transliterateRu(text) {
  return Array.from(text.toLowerCase()).map((ch) => TRANSLIT[ch] ?? ch).join("");
}

function registrableDomain(url) {
  try {
    let host = new URL(url).hostname.toLowerCase();
    if (host.startsWith("www.")) host = host.slice(4);
    const parts = host.split(".");
    if (parts.length >= 3 && ["co", "com", "org", "net", "gov", "edu", "ac"].includes(parts[parts.length - 2])) {
      return parts.slice(-3).join(".");
    }
    return parts.length >= 2 ? parts.slice(-2).join(".") : host;
  } catch {
    return "";
  }
}

// Слить выдачи и поднять сайт, который встретился чаще: официальный бренд
// обычно даёт несколько страниц одного домена, а клон — одну. Адреса при
// этом остаются из реальной выдачи, домен не угадывается.
function mergeHits(groups, limit) {
  const seen = new Set();
  const merged = [];
  for (const hits of groups) {
    for (const hit of hits) {
      if (seen.has(hit.url)) continue;
      seen.add(hit.url);
      merged.push(hit);
    }
  }
  const counts = new Map();
  for (const hit of merged) {
    const domain = registrableDomain(hit.url);
    counts.set(domain, (counts.get(domain) || 0) + 1);
  }
  merged.sort((a, b) => (counts.get(registrableDomain(b.url)) || 0) - (counts.get(registrableDomain(a.url)) || 0));
  return merged.slice(0, limit);
}




async function run(command) {
  const action = String(command.action || "").toLowerCase();
  let tab = await activeTab();

  if (action === "search") {
    const query = String(command.query || "").trim();
    if (!query) throw new Error("Пустой поисковый запрос.");
    const limit = Math.max(1, Math.min(Number(command.limit) || 6, 10));
    // Первый поисковик — Яндекс (выбор владельца, 2026-11-03). На
    // автоматические запросы он иногда отвечает 429/капчей; тогда честный
    // путь — запасная выдача DuckDuckGo, а не ложное «ничего не найдено».
    let page = await navigate(tab, `https://yandex.ru/search/?text=${encodeURIComponent(query)}`);
    await waitForResults(tab, "li.serp-item");
    let hits = await yandexHits(tab, limit);
    let engine = "Яндекс";
    let yandexBlocked = false;
    if (!hits.length) {
      const current = await state(tab);
      const body = await inject(tab, () => (document.body?.innerText || "").slice(0, 4000));
      yandexBlocked = isBlockedText(current.title, body);
      // Пустая разметка тоже повод попробовать второй поисковик: так
      // «не нашлось» не путается с «поиск не состоялся».
      engine = "DuckDuckGo";
      const duckSearch = async (term) => {
        page = await navigate(tab, `https://html.duckduckgo.com/html/?q=${encodeURIComponent(term)}`);
        await waitForResults(tab, ".result");
        return duckHits(tab, limit);
      };
      const groups = [await duckSearch(query)];
      const translit = transliterateRu(query);
      if (/[\u0400-\u04ff]/.test(query) && translit !== query.toLowerCase()) {
        groups.push(await duckSearch(translit));
      }
      hits = mergeHits(groups, limit);
      if (!hits.length) {
        const duckBody = await inject(tab, () => (document.body?.innerText || "").slice(0, 4000));
        if (yandexBlocked || isBlockedText(page.title, duckBody)) {
          throw new Error("Поисковики ограничили запросы (429/капча); поиск не состоялся.");
        }
        return `Поиск «${query}» в текущей вкладке: ничего не найдено.\nАдрес: ${page.url}`;
      }
    }
    return [
      `Поиск «${query}» в текущей вкладке (${engine}) — находок: ${hits.length}:`,
      ...hits.map((hit, index) => `\n${index + 1}. ${hit.title}\n   Адрес: ${hit.url}\n   Выдержка: ${hit.snippet}`),
      `\nСтраница выдачи: ${page.url}`,
    ].join("\n");
  }

  if (action === "open" || action === "new_tab") {
    const url = String(command.url || "").trim();
    if (!/^https?:\/\//i.test(url)) throw new Error("Для открытия нужен http(s)-адрес.");
    if (action === "new_tab") {
      tab = await chrome.tabs.create({ url: "about:blank", active: true, windowId: tab.windowId });
    }
    const page = await navigate(tab, url);
    return `Открыто: ${page.url}\nЗаголовок: ${page.title || "без заголовка"}`;
  }

  if (action === "state") {
    const page = await state(tab);
    return `Открыто: ${page.url}\nЗаголовок: ${page.title || "без заголовка"}`;
  }

  if (action === "read") {
    const selector = String(command.selector || "").trim();
    const data = await inject(tab, (selector, limit) => {
      const element = selector ? document.querySelector(selector) : document.body;
      if (!element) throw new Error(`На странице нет элемента ${selector}.`);
      return (element.innerText || element.textContent || "").slice(0, limit);
    }, [selector, MAX_TEXT]);
    const page = await state(tab);
    return `Страница: ${page.title}\nАдрес: ${page.url}\n\n${data}`;
  }

  if (action === "click") {
    const text = String(command.text || "").trim();
    if (!text) throw new Error("Для нажатия укажи видимый текст ссылки или кнопки.");
    const href = await inject(tab, (needle) => {
      const norm = (value) => (value || "").replace(/\s+/g, " ").trim().toLocaleLowerCase();
      const wanted = norm(needle);
      const elements = Array.from(document.querySelectorAll("a[href],button,[role=button]"));
      const target = elements.find((item) => norm(item.innerText || item.getAttribute("aria-label")) === wanted)
        || elements.find((item) => norm(item.innerText || item.getAttribute("aria-label")).includes(wanted));
      if (!target) throw new Error(`На странице нет элемента «${needle}».`);
      if (target instanceof HTMLAnchorElement && /^https?:\/\//i.test(target.href)) return target.href;
      target.click();
      return "";
    }, [text]);
    if (href) await navigate(tab, href);
    else await wait(800);
    const page = await state(tab);
    return `Нажато: ${text}\nСейчас открыто: ${page.url}\nЗаголовок: ${page.title || "без заголовка"}`;
  }

  if (action === "fill") {
    const selector = String(command.selector || "").trim();
    const value = String(command.text || "");
    if (!selector) throw new Error("Для заполнения нужен CSS-селектор поля.");
    await inject(tab, (selector, value) => {
      const element = document.querySelector(selector);
      if (!element) throw new Error(`На странице нет поля ${selector}.`);
      if (element instanceof HTMLInputElement && element.type === "password") {
        throw new Error("Заполнение password-полей через интернет-инструмент запрещено.");
      }
      if (!(element instanceof HTMLInputElement || element instanceof HTMLTextAreaElement || element instanceof HTMLSelectElement)) {
        throw new Error("Целевой элемент не является полем ввода.");
      }
      element.focus();
      element.value = value;
      element.dispatchEvent(new Event("input", { bubbles: true }));
      element.dispatchEvent(new Event("change", { bubbles: true }));
    }, [selector, value]);
    return `Поле заполнено: ${selector}`;
  }

  if (action === "press") {
    const key = String(command.key || "").trim();
    const selector = String(command.selector || "").trim();
    if (!key) throw new Error("Для нажатия клавиши укажи key.");
    await inject(tab, (selector, key) => {
      const target = selector ? document.querySelector(selector) : document.activeElement;
      if (!target) throw new Error("Нет активного элемента для клавиши.");
      if (key === "Enter" && target instanceof HTMLElement) {
        const form = target.closest("form");
        if (form) {
          form.requestSubmit();
          return;
        }
      }
      target.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true }));
      target.dispatchEvent(new KeyboardEvent("keyup", { key, bubbles: true }));
    }, [selector, key]);
    await wait(500);
    const page = await state(tab);
    return `Клавиша ${key} обработана.\nСейчас открыто: ${page.url}\nЗаголовок: ${page.title || "без заголовка"}`;
  }

  if (action === "links") {
    const links = await inject(tab, (limit) => Array.from(document.querySelectorAll("a[href]"))
      .map((anchor) => ({ text: (anchor.innerText || anchor.textContent || "").trim(), url: anchor.href }))
      .filter((link) => /^https?:\/\//i.test(link.url))
      .slice(0, limit), [MAX_LINKS]);
    if (!links.length) return "На текущей странице не найдено ссылок.";
    return links.map((link) => `- ${link.text} — ${link.url}`).join("\n");
  }

  if (action === "tabs") {
    const tabs = await chrome.tabs.query({ currentWindow: true });
    return tabs.map((item, index) => `${index + 1}${item.active ? " (активная)" : ""}. ${item.title || "без заголовка"}\n   ${item.url || ""}`)
      .join("\n");
  }

  if (action === "switch") {
    const target = String(command.target || "").trim().toLocaleLowerCase();
    if (!target) throw new Error("Для переключения укажи номер, заголовок или адрес вкладки.");
    const tabs = await chrome.tabs.query({ currentWindow: true });
    const index = Number.parseInt(target, 10);
    let match = Number.isInteger(index) && String(index) === target ? tabs[index - 1] : null;
    match ||= tabs.find((item) => (item.title || "").toLocaleLowerCase().includes(target)
      || (item.url || "").toLocaleLowerCase().includes(target));
    if (!match || typeof match.id !== "number") throw new Error(`Не нашла вкладку «${target}».`);
    await chrome.tabs.update(match.id, { active: true });
    await chrome.windows.update(match.windowId, { focused: true });
    tab = await chrome.tabs.get(match.id);
    return `Активна вкладка: ${tab.title || "без заголовка"}\nАдрес: ${tab.url || ""}`;
  }

  if (action === "back" || action === "forward") {
    await inject(tab, (direction) => window.history[direction](), [action]);
    await wait(500);
    const page = await state(tab);
    return `После ${action}: ${page.url}\nЗаголовок: ${page.title || "без заголовка"}`;
  }

  if (action === "reload") {
    const load = waitForLoad(tab.id);
    await chrome.tabs.reload(tab.id);
    await load;
    const page = await state(tab);
    return `После reload: ${page.url}\nЗаголовок: ${page.title || "без заголовка"}`;
  }

  throw new Error(`Неизвестное действие internet: ${action}`);
}

async function sendResult(id, result) {
  await fetch(bridgeUrl("/result"), {
    method: "POST",
    headers: { "Content-Type": "text/plain;charset=UTF-8" },
    body: JSON.stringify({ id, ...result }),
  });
}

async function pollBridge() {
  if (polling) return;
  polling = true;
  while (true) {
    // Вызов chrome.* API сбрасывает 30-секундный таймер бездействия
    // service worker (Chrome 114+), иначе Chrome убивает воркер среди
    // цикла, а обычный fetch активностью не считается.
    try {
      await chrome.runtime.getPlatformInfo();
    } catch {
      // нет прав/контекста — работаем дальше, будильник подстрахует.
    }
    try {
      const response = await fetch(bridgeUrl("/next"), { cache: "no-store" });
      if (!response.ok) {
        await wait(1500);
        continue;
      }
      const item = await response.json();
      if (item.empty || !item.id || !item.command) continue;
      try {
        const content = await run(item.command);
        await sendResult(item.id, { ok: true, content });
      } catch (error) {
        await sendResult(item.id, { ok: false, error: error instanceof Error ? error.message : String(error) });
      }
    } catch {
      await wait(1500);
    }
  }
}

// Chrome 3 (MV3) выгружает service worker по простою, и цикл опроса умирает
// вместе с ним: мост перестаёт видеть расширение и уходит в отдельный
// браузер IXI. Будильник — единственный способ вернуть опрос: он поднимает
// воркер каждые полминуты, и pollBridge перезапускается (состояние `polling`
// живёт только внутри экземпляра воркера).
const ALARM = "ixi-poll";

function ensureAlarm() {
  // delayInMinutes ниже 0,5 Chrome 120+ считает ошибкой и бросает
  // исключение прямо в скрипте воркера — до него дело доходить не должно.
  chrome.alarms.create(ALARM, { periodInMinutes: 0.5, delayInMinutes: 0.5 });
}

chrome.alarms.onAlarm.addListener((alarm) => {
  if (alarm.name !== ALARM) return;
  void pollBridge();
});

chrome.runtime.onInstalled.addListener(() => {
  ensureAlarm();
  void pollBridge();
});

chrome.runtime.onStartup.addListener(() => {
  ensureAlarm();
  void pollBridge();
});

// Синхронный бросок в скрипте верхнего уровня убивает воркер целиком,
// поэтому каждый вызов страхуем отдельно — падение будильника не должно
// мешать циклу опроса и наоборот.
try {
  ensureAlarm();
} catch (error) {
  console.warn("ensureAlarm:", error);
}

try {
  void pollBridge();
} catch (error) {
  console.warn("pollBridge:", error);
}
