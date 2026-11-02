//! Electron main — оболочка Command Center (этап 13, ADR-0023).
//!
//! Правила оболочки:
//! - renderer не имеет Node (`nodeIntegration: false`), изолирован
//!   (`contextIsolation: true`) и работает в песочнице (`sandbox: true`);
//! - preload отдаёт только `window.ixi` и только разрешённые команды;
//! - локальные файлы `ui/dist` раздаются по схеме `ixi://`, а не по `file://`,
//!   поэтому CSP применяется к каждому ответу;
//! - навигация и новые окна закрыты: внешние переходы отклоняются;
//! - ядро IXI остаётся отдельным процессом (подэтап 4), ядро не зависит от
//!   Electron.

import {
  BrowserWindow,
  Menu,
  app,
  dialog,
  ipcMain,
  net,
  protocol,
  session,
} from "electron";
import * as fs from "node:fs";
import * as path from "node:path";
import { pathToFileURL } from "node:url";

import { COMMANDS } from "./core-contract";
import { coreRequest, coreStatus, onCoreStatusChange, shutdownCore, startCore } from "./core";
import { notificationsSupported, notify } from "./notifications";
import { registerToggleShortcut, releaseShortcuts, type ShortcutState } from "./shortcuts";
import { createTray, type TrayController } from "./tray";

/// Схема локальных ресурсов: `ixi://app/index.html`.
const APP_SCHEME = "ixi";
const APP_HOST = "app";
const APP_URL = `${APP_SCHEME}://${APP_HOST}/`;

/// Корень репозитория: `apps/electron/dist` → `../../..`.
const ROOT = path.resolve(__dirname, "../../..");
const UI_DIST = path.join(ROOT, "ui", "dist");
const PRELOAD = path.join(__dirname, "preload.js");
/// Иконка окна/панели задач: тот же «глаз», что в трее и установщике.
const APP_ICON = path.join(ROOT, "assets", "ixi.ico");
/// Windows: единый AUMID для панели задач, уведомлений и ярлыка.
app.setAppUserModelId("local.ixi.command-center");

/// Dev-режим: `IXI_DEV_URL=http://127.0.0.1:1420`.
const DEV_URL = process.env.IXI_DEV_URL ?? null;
/// Дымовой режим: окно загружается, печатается результат, процесс выходит.
const SMOKE = process.argv.includes("--smoke");
const SMOKE_TIMEOUT_MS = 120_000;

// Isolate Chromium's cache/session during packaged smoke runs. Otherwise a
// smoke process started beside the interactive app competes for the same
// default userData locks and may exit before emitting its JSON report.
if (SMOKE && process.env.IXI_DATA_DIR) {
  app.setPath(
    "userData",
    path.join(process.env.IXI_DATA_DIR, "electron-user-data"),
  );
}

const CSP = [
  "default-src 'self'",
  "script-src 'self'",
  "style-src 'self' 'unsafe-inline'",
  "img-src 'self' data: blob:",
  "font-src 'self' data:",
  "media-src 'self' blob: data:",
  "connect-src 'self'",
  "object-src 'none'",
  "frame-src 'none'",
  "base-uri 'none'",
  "form-action 'none'",
].join("; ");

/// CSP для Vite dev-сервера: только локальный HMR, только в разработке.
const DEV_CSP = [
  "default-src 'self' http://127.0.0.1:1420",
  "script-src 'self' 'unsafe-inline' http://127.0.0.1:1420",
  "style-src 'self' 'unsafe-inline'",
  "img-src 'self' data: blob:",
  "font-src 'self' data:",
  "media-src 'self' blob: data:",
  "connect-src 'self' http://127.0.0.1:1420 ws://127.0.0.1:1420",
  "object-src 'none'",
  "frame-src 'none'",
  "base-uri 'none'",
  "form-action 'none'",
].join("; ");

const MIME: Readonly<Record<string, string>> = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".mjs": "text/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".json": "application/json; charset=utf-8",
  ".svg": "image/svg+xml",
  ".png": "image/png",
  ".jpg": "image/jpeg",
  ".jpeg": "image/jpeg",
  ".webp": "image/webp",
  ".ico": "image/x-icon",
  ".woff": "font/woff",
  ".woff2": "font/woff2",
  ".ttf": "font/ttf",
  ".wav": "audio/wav",
  ".mp3": "audio/mpeg",
  ".wasm": "application/wasm",
  ".map": "application/json; charset=utf-8",
};

let mainWindow: BrowserWindow | null = null;
let tray: TrayController | null = null;
let shortcut: ShortcutState | null = null;
let smokeFinished = false;
let schedulePollTimer: NodeJS.Timeout | null = null;
let schedulePollBusy = false;
let schedulePollStopped = false;
let schedulePollStartedAt = Date.now();
let scheduleEventCursor = 0;

/// Сведения о системных интеграциях для дымового прогона и диагностики.
let shellInfo: Record<string, unknown> = {
  tray: false,
  shortcut: null,
  notifications: false,
};

// Схема должна быть зарегистрирована до `app.whenReady()`.
protocol.registerSchemesAsPrivileged([
  {
    scheme: APP_SCHEME,
    privileges: {
      standard: true,
      secure: true,
      supportFetchAPI: true,
      corsEnabled: true,
      stream: true,
    },
  },
]);

function headersFor(extension: string): Headers {
  const headers = new Headers();
  headers.set(
    "Content-Type",
    MIME[extension] ?? "application/octet-stream",
  );
  headers.set("Content-Security-Policy", CSP);
  headers.set("X-Content-Type-Options", "nosniff");
  headers.set("Referrer-Policy", "no-referrer");
  headers.set(
    "Cache-Control",
    extension === ".html"
      ? "no-store"
      : "public, max-age=31536000, immutable",
  );
  return headers;
}

async function fileResponse(filePath: string): Promise<Response | null> {
  const extension = path.extname(filePath).toLowerCase();
  try {
    const response = await net.fetch(pathToFileURL(filePath).toString());
    if (!response.ok) {
      return null;
    }
    return new Response(response.body, {
      status: 200,
      headers: headersFor(extension),
    });
  } catch {
    return null;
  }
}

/// Раздача `ui/dist` по `ixi://app/...` с CSP на каждом ответе.
async function serveApp(request: Request): Promise<Response> {
  const url = new URL(request.url);
  if (url.host !== APP_HOST) {
    return new Response("Не найдено", { status: 404 });
  }

  let relative = decodeURIComponent(url.pathname);
  if (relative === "" || relative === "/") {
    relative = "/index.html";
  }

  const distRoot = path.resolve(UI_DIST);
  const requested = path.resolve(path.join(distRoot, relative));
  if (requested !== distRoot && !requested.startsWith(distRoot + path.sep)) {
    return new Response("Запрещено", { status: 403 });
  }

  const exact = await fileResponse(requested);
  if (exact) {
    return exact;
  }

  // SPA-фолбэк: неизвестный путь без расширения отдаёт index.html, чтобы
  // перезагрузка не показывала пустой экран. Ассеты не подменяются.
  if (path.extname(requested) === "") {
    const fallback = await fileResponse(path.join(distRoot, "index.html"));
    if (fallback) {
      return fallback;
    }
  }

  return new Response("Не найдено", { status: 404 });
}

function registerIpc(): void {
  ipcMain.handle(
    "ixi:invoke",
    async (_event, command: unknown, args: unknown) => {
      if (typeof command !== "string" || !COMMANDS.has(command)) {
        return {
          ok: false,
          error: `Команда IPC не разрешена: ${String(command)}`,
        };
      }
      try {
        const value = await coreRequest(command, args);
        return { ok: true, value: value ?? null };
      } catch (error) {
        return {
          ok: false,
          error: error instanceof Error ? error.message : String(error),
        };
      }
    },
  );

  ipcMain.handle("ixi:core-status", () => coreStatus());
  ipcMain.handle("ixi:app-version", () => app.getVersion());
}

/** Показывать системные уведомления только по новым событиям ядра. */
function startScheduleNotifications(): void {
  if (SMOKE || schedulePollTimer || schedulePollStopped) return;
  schedulePollStartedAt = Date.now();
  const poll = async (): Promise<void> => {
    if (schedulePollBusy || schedulePollStopped) return;
    schedulePollBusy = true;
    try {
      const result = await coreRequest("events", { limit: 256 });
      if (Array.isArray(result)) {
        const events = result.filter((item): item is {
          id: number; kind: string; message: string; timestampMs: number;
        } => typeof item === "object" && item !== null
          && typeof (item as Record<string, unknown>).id === "number"
          && (item as Record<string, unknown>).kind === "schedule_notification"
          && typeof (item as Record<string, unknown>).message === "string"
          && typeof (item as Record<string, unknown>).timestampMs === "number");
        const fresh = events
          .filter((event) => event.id > scheduleEventCursor && event.timestampMs >= schedulePollStartedAt)
          .sort((left, right) => left.id - right.id);
        if (events.length > 0) {
          const newestId = Math.max(...events.map((event) => event.id));
          for (const event of fresh) {
            if (scheduleEventCursor > 0 && event.id < scheduleEventCursor - 256) continue;
            notify("Напоминание IXI", event.message);
          }
          scheduleEventCursor = Math.max(scheduleEventCursor, newestId);
        }
      }
    } catch {
      // Ядро может запускаться позже оболочки; следующий цикл повторит чтение.
    } finally {
      schedulePollBusy = false;
      if (!schedulePollStopped) schedulePollTimer = setTimeout(() => { void poll(); }, 5_000);
    }
  };
  void poll();
}

function hardenSession(): void {
  // Голосовой диалог захватывает микрофон в renderer (Web Audio), поэтому
  // `media` разрешается — но только звук и только нашему окну. Камера,
  // уведомления, геолокация и прочее по-прежнему отклоняются: захват экрана и
  // системный голос живут в Rust и браузерных разрешений не требуют.
  const isOurWindow = (contents: Electron.WebContents | null): boolean => {
    if (!contents) {
      return false;
    }
    const url = contents.getURL();
    return DEV_URL ? url.startsWith(DEV_URL) : url.startsWith(APP_URL);
  };
  session.defaultSession.setPermissionRequestHandler(
    (contents, permission, callback, details) => {
      if (permission !== "media") {
        callback(false);
        return;
      }
      const types = "mediaTypes" in details ? (details.mediaTypes ?? []) : [];
      const audioOnly = types.every((type) => type === "audio");
      callback(audioOnly && isOurWindow(contents));
    },
  );
  session.defaultSession.setPermissionCheckHandler(
    (contents, permission, _origin, details) => {
      if (permission !== "media" || !isOurWindow(contents)) {
        return false;
      }
      return details.mediaType === undefined || details.mediaType === "audio";
    },
  );

  if (DEV_URL) {
    session.defaultSession.webRequest.onHeadersReceived((details, callback) => {
      const responseHeaders = details.responseHeaders ?? {};
      responseHeaders["Content-Security-Policy"] = [DEV_CSP];
      callback({ responseHeaders });
    });
  }
}

function createWindow(): BrowserWindow {
  const window = new BrowserWindow({
    width: 1600,
    height: 1000,
    minWidth: 1100,
    minHeight: 700,
    show: false,
    center: true,
    backgroundColor: "#07070C",
    title: "IXI - Command Center",
    icon: APP_ICON,
    autoHideMenuBar: true,
    webPreferences: {
      preload: PRELOAD,
      contextIsolation: true,
      sandbox: true,
      nodeIntegration: false,
      nodeIntegrationInWorker: false,
      webviewTag: false,
      spellcheck: false,
      devTools: !app.isPackaged,
    },
  });

  window.removeMenu();

  // Windows: значок кнопки панели задач берётся из AppUserModel, а не из exe.
  window.setAppDetails({
    appId: "local.ixi.command-center",
    appIconPath: APP_ICON,
    appIconIndex: 0,
    relaunchDisplayName: "IXI Command Center",
    relaunchCommand: app.isPackaged
      ? `"${process.execPath}"`
      : `"${process.execPath}" "${app.getAppPath()}"`,
  });

  // Навигация только внутри оболочки; внешние ссылки не открываются.
  window.webContents.on("will-navigate", (event, target) => {
    const allowed = DEV_URL
      ? target.startsWith(DEV_URL)
      : target.startsWith(APP_URL);
    if (!allowed) {
      event.preventDefault();
      process.stderr.write(`[ixi] переход отклонён: ${target}\n`);
    }
  });

  // Диагностика: логи renderer'а (ошибки и console.log) в терминал оболочки.
  // Electron 45 отдаёт сведения события объектом, а не позиционными
  // аргументами; старый вид объявлен устаревшим и скоро исчезнет.
  window.webContents.on("console-message", (details) => {
    process.stdout.write(`[renderer:${details.lineNumber}] ${details.message}\n`);
  });

  window.webContents.setWindowOpenHandler(() => ({ action: "deny" }));

  window.once("ready-to-show", () => {
    if (!SMOKE) {
      window.show();
      // Повторно применяем значок после показа: Windows кэширует иконку
      // неактивной кнопки панели задач в момент создания окна.
      window.setIcon(APP_ICON);
    }
  });

  window.on("closed", () => {
    if (mainWindow === window) {
      mainWindow = null;
    }
  });

  return window;
}

/// Показать окно и вернуть фокус (трей, горячая клавиша).
function showWindow(): void {
  if (!mainWindow) {
    return;
  }
  if (mainWindow.isMinimized()) {
    mainWindow.restore();
  }
  mainWindow.show();
  mainWindow.focus();
}

/// Переключить видимость окна (глобальная горячая клавиша).
function toggleWindow(): void {
  if (!mainWindow) {
    return;
  }
  if (mainWindow.isVisible() && mainWindow.isFocused()) {
    mainWindow.hide();
    return;
  }
  showWindow();
}

function finishSmoke(ok: boolean, detail: string, extra?: unknown): void {
  if (smokeFinished) {
    return;
  }
  smokeFinished = true;
  const payload = {
    smoke: ok ? "ok" : "fail",
    detail,
    url: mainWindow?.webContents.getURL() ?? null,
    core: coreStatus(),
    shell: shellInfo,
    extra: extra ?? null,
  };
  process.stdout.write(`${JSON.stringify(payload)}\n`);
  setTimeout(() => app.exit(ok ? 0 : 1), 150);
}

/// Ответ renderer на дымовую проверку.
interface SmokeInfo {
  rootNodes?: number;
  bridge?: boolean;
  core?: unknown;
  denied?: string | null;
  walk?: { pages?: Array<{ name: string; nodes: number; error: string | null }>; failures?: string[] };
  expected?: number;
  title?: string;
  url?: string;
}

/// Дымовая проверка renderer: React смонтирован, preload-мост есть,
/// неизвестная команда отклоняется, обращение к ещё не подключённому ядру
/// даёт честную ошибку, а каждая страница открывается без ошибок моста.
const SMOKE_SCRIPT = `(async () => {
  const rootNodes = document.getElementById("root")?.childElementCount ?? 0;
  const bridge = typeof window.ixi?.invoke === "function";
  let core = null;
  let denied = null;
  if (bridge) {
    try {
      core = await window.ixi.invoke("system_state");
    } catch (error) {
      core = { error: String(error?.message ?? error) };
    }
    try {
      await window.ixi.invoke("rm_rf");
      denied = "неожиданный успех";
    } catch (error) {
      denied = String(error?.message ?? error);
    }
  }

  const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
  const walk = { pages: [], failures: [] };
  const readError = () => {
    const alert = document.querySelector(".notice--error");
    if (!alert) return null;
    return (alert.textContent ?? "").trim().slice(0, 200) || "ошибка без текста";
  };
  const visit = async (name) => {
    await sleep(600);
    const content = document.getElementById("content");
    const nodes = content ? content.querySelectorAll("*").length : 0;
    const error = readError();
    walk.pages.push({ name, nodes, error });
    if (error) walk.failures.push(name + ": " + error);
    if (nodes < 2) walk.failures.push(name + ": пустая страница");
  };
  const navItems = () => Array.from(document.querySelectorAll(".nav__item"));
  // Кнопки, которые ведут дальше: ссылки сцены, строки состояния, панели.
  const TARGETS =
    ".stat--button, .unavailable--button, .panel__open, .scene__linkrow button, button.scene__row";
  let expected = 0;

  if (bridge) {
    // Сколько переходов на каждом разделе — считаем заранее, чтобы потом
    // проверить, что пройдены все, а не сколько-то.
    const counts = [];
    const names = [];
    const nav = navItems();
    for (let index = 0; index < nav.length; index += 1) {
      nav[index].click();
      await sleep(500);
      names.push((nav[index].textContent ?? "").trim() || "раздел " + (index + 1));
      counts.push(document.querySelectorAll(TARGETS).length);
    }
    expected = names.length + counts.reduce((sum, value) => sum + value, 0);

    for (let index = 0; index < names.length; index += 1) {
      navItems()[index].click();
      await sleep(400);
      await visit(names[index]);
      for (let k = 0; k < counts[index]; k += 1) {
        navItems()[index].click();
        await sleep(400);
        const target = document.querySelectorAll(TARGETS)[k];
        if (!target) {
          walk.failures.push(names[index] + ": кнопка исчезла");
          continue;
        }
        const label =
          (target.getAttribute("title") ||
            target.getAttribute("aria-label") ||
            (target.textContent ?? "").trim().slice(0, 40) ||
            "элемент") + " #" + (k + 1);
        target.click();
        await visit(names[index] + " → " + label);
      }
    }
    navItems()[0]?.click();
    await sleep(400);
  }

  return {
    rootNodes,
    bridge,
    core,
    denied,
    walk,
    expected,
    title: document.title,
    url: location.href,
  };
})()`;

async function boot(): Promise<void> {
  Menu.setApplicationMenu(null);

  await protocol.handle(APP_SCHEME, serveApp);
  registerIpc();
  hardenSession();

  const window = createWindow();
  mainWindow = window;

  tray = createTray({
    onShow: showWindow,
    onHide: () => mainWindow?.hide(),
    onQuit: () => app.quit(),
  });
  shortcut = registerToggleShortcut(toggleWindow);
  tray?.setShortcut(shortcut.accelerator, shortcut.registered, shortcut.note);
  shellInfo = {
    tray: tray !== null,
    shortcut,
    notifications: notificationsSupported(),
  };

  onCoreStatusChange((status) => {
    tray?.setCoreStatus(status.state, status.note);
    if (status.state === "failed" && !SMOKE) {
      notify("Ядро IXI остановилось", status.note);
    }
  });
  tray?.setCoreStatus(coreStatus().state, coreStatus().note);
  startCore();
  startScheduleNotifications();

  if (!DEV_URL && !fs.existsSync(path.join(UI_DIST, "index.html"))) {
    const message = `Сборка интерфейса не найдена: ${UI_DIST}. Выполните npm --prefix ui run build.`;
    if (SMOKE) {
      finishSmoke(false, message);
      return;
    }
    dialog.showErrorBox("IXI — нет сборки интерфейса", message);
    app.quit();
    return;
  }

  if (SMOKE) {
    setTimeout(
      () => finishSmoke(false, "таймаут загрузки окна"),
      SMOKE_TIMEOUT_MS,
    );
    window.webContents.once("did-finish-load", () => {
      void window.webContents
        .executeJavaScript(SMOKE_SCRIPT, true)
        .then((info: SmokeInfo) => {
          const rootNodes = Number(info?.rootNodes ?? 0);
          const core = info?.core as
            | { core?: { status?: string }; error?: string }
            | null
            | undefined;
          const coreOk =
            (typeof core?.core?.status === "string" && core.core.status.length > 0) ||
            (typeof core?.error === "string" &&
              /Ядро (IXI )?не (подключено|собрано)/.test(core.error));
          const deniedOk =
            typeof info?.denied === "string" &&
            info.denied.includes("не разрешена");
          const walk = info?.walk;
          const pages = walk?.pages ?? [];
          const failures = walk?.failures ?? [];
          const expected = Number(info?.expected ?? 0);
          // Число страниц не задано константой: структура интерфейса меняется,
          // а проверка должна требовать, чтобы пройдены все разделы и все
          // найденные на них переходы.
          const walkOk =
            expected > 0 &&
            pages.length >= expected &&
            failures.length === 0 &&
            pages.every((page) => page.nodes > 1 && page.error === null);
          const ok =
            rootNodes > 0 && Boolean(info?.bridge) && coreOk && deniedOk && walkOk;
          const why = failures.length
            ? failures.join("; ")
            : [
                rootNodes > 0 ? "" : "React не смонтирован",
                info?.bridge ? "" : "мост недоступен",
                pages.length < expected
                  ? "страниц " + pages.length + " из " + expected
                  : "",
                coreOk ? "" : "ядро не отвечает",
                deniedOk ? "" : "опасная команда не отклонена",
              ]
                .filter(Boolean)
                .join("; ");
          finishSmoke(
            ok,
            ok
              ? "окно загружено, мост, IPC и все страницы проверены"
              : "окно загружено, но проверка не прошла: " + why,
            info,
          );
        })
        .catch((error: unknown) => {
          const message = error instanceof Error ? error.message : String(error);
          finishSmoke(false, `renderer не ответил: ${message}`);
        });
    });
    window.webContents.once(
      "did-fail-load",
      (_event, code, description, url) =>
        finishSmoke(false, `ошибка загрузки ${code} ${description} ${url}`),
    );
    window.webContents.once("render-process-gone", (_event, details) =>
      finishSmoke(false, `renderer упал: ${details.reason}`),
    );
  }

  try {
    await window.loadURL(DEV_URL ?? `${APP_URL}index.html`);
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    if (SMOKE) {
      finishSmoke(false, `loadURL: ${message}`);
      return;
    }
    dialog.showErrorBox("IXI — окно не загрузилось", message);
    app.quit();
  }
}

const singleInstance = app.requestSingleInstanceLock();
if (!singleInstance) {
  app.quit();
} else {
  app.on("second-instance", () => {
    if (mainWindow) {
      if (mainWindow.isMinimized()) {
        mainWindow.restore();
      }
      mainWindow.focus();
    }
  });

  app.on("web-contents-created", (_event, contents) => {
    // Встроенные webview запрещены целиком.
    contents.on("will-attach-webview", (event) => event.preventDefault());
  });

  app.whenReady().then(boot).catch((error: unknown) => {
    const message = error instanceof Error ? error.message : String(error);
    if (SMOKE) {
      finishSmoke(false, `boot: ${message}`);
      return;
    }
    dialog.showErrorBox("IXI — оболочка не запустилась", message);
    app.exit(1);
  });

  app.on("before-quit", () => shutdownCore());
  app.on("will-quit", () => {
    schedulePollStopped = true;
    if (schedulePollTimer) clearTimeout(schedulePollTimer);
    schedulePollTimer = null;
    releaseShortcuts();
    tray?.destroy();
    tray = null;
  });
  app.on("window-all-closed", () => app.quit());
}
