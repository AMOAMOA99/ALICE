"""Browser worker для IXI (Шаг 12.6.1.7).

Playwright + установленный Chrome. Два режима:

* **тихий** (`visible: false`) — изолированный контекст без профиля, cookies и
  паролей; так работает `web.search`/`web.read`, где окно только мешает;
* **видимый** (`visible: true`) — настоящее окно Chrome, которое человек
  видит и может перехватить. Сначала пробуем подключиться к уже запущенному
  Chrome по CDP (тогда это буквально «его браузер» с его вкладками и
  логинами), иначе поднимаем Chrome с отдельным постоянным профилем IXI —
  логины переживают перезапуск, но личный профиль не трогается.

Зачем: управлять браузером через `ui.keys` + `ui.type` — это имитация
человека там, где есть прямая дорога. Живой прогон 2026-11-01 показал цену:
адрес попал в буфер, но не вставился, проверка по OCR не нашла ввод, и
модель отчиталась о переходе, которого не видела.

Обмен — построчный JSON через stdin/stdout. Содержимое страниц считается
недоверенным: воркер только выполняет явные команды, не меняет разрешения
и не обходит CAPTCHA/MFA.
"""

import base64
import json
import os
import re
import sys
import tempfile
import time
from collections import Counter
from urllib.parse import parse_qs, quote_plus, unquote, urlparse


def yandex_url(href, path_text=""):
    """Настоящий адрес результата Яндекса.

    У обычных карточек href — прямой адрес. У рекламных ведёт через счётчик
    yabs.yandex.ru/count/…, и настоящий адрес виден только в строке пути
    «домен›путь»: без него модель открывала бы переходник поисковика.
    """
    href = (href or "").strip()
    if href.startswith(("http://", "https://")) and not re.match(
        r"https?://(yabs\.)?yandex\.ru/", href, re.IGNORECASE
    ):
        return href
    parts = [part.strip().rstrip("…") for part in (path_text or "").split("›")]
    parts = [part for part in parts if part]
    if not parts:
        return ""
    # Путь в строке пути — витринный текст, а не URL: с пробелами он не
    # открывается, поэтому в таком случае остаётся домен.
    tail = "/".join(parts[1:])
    if tail and re.search(r"\s", tail):
        tail = ""
    return "https://" + parts[0] + ("/" + tail if tail else "")


def duckduckgo_url(href):
    """Настоящий адрес результата DuckDuckGo.

    В HTML-выдаче ссылки идут через редирект `duckduckgo.com/l/?uddg=…`;
    без раскрытия параметра модель открывала бы переходник поисковика.
    """
    href = (href or "").strip()
    if href.startswith("//"):
        href = "https:" + href
    parsed = urlparse(href)
    if "duckduckgo.com" in parsed.netloc and parsed.path.startswith("/l/"):
        target = parse_qs(parsed.query).get("uddg")
        if target:
            href = unquote(target[0])
            parsed = urlparse(href)
    if parsed.scheme in ("http", "https") and "duckduckgo.com" not in parsed.netloc:
        return href
    return ""


def is_block_page(title, body):
    """Поисковик ограничил запросы, а не «ничего не найдено».

    Яндекс на автоматические запросы отдаёт страницу 429, иногда без слова
    captcha. Принять её за пустую выдачу — соврать, что сайта нет.
    """
    text = f"{title or ''}\n{body or ''}".lower()
    markers = (
        "smartcaptcha",
        "captcha",
        "вы не робот",
        "подтвердите, что запросы",
        "очень похоже, что запросы",
        "unusual traffic",
        "confirm you are human",
        "too many requests",
        "access denied",
        "код 429",
        " 429 ",
        "запросы с вашего ip",
    )
    if (title or "").strip() == "429":
        return True
    return any(marker in text for marker in markers)


def read_yandex(page):
    return page.eval_on_selector_all(
        # textContent, а не innerText: у скрытых элементов innerText пуст,
        # textContent отдаёт текст как есть.
        "li.serp-item",
        "els => els.map(e => {"
        "  const t = e.querySelector('a.OrganicTitle-Link, a.OrganicTitle');"
        "  if (!t) return null;"
        "  const s = e.querySelector('.OrganicTextContentSpan, .TextContainer');"
        "  const p = e.querySelector('.Organic-Path, .Path-Item');"
        "  return {title: t.textContent, href: t.href,"
        "          path: p ? p.textContent : '',"
        "          snippet: s ? s.textContent : ''};"
        "}).filter(Boolean)",
    )


def read_duckduckgo(page):
    return page.eval_on_selector_all(
        ".result:not(.result--ad)",
        "els => els.map(e => {"
        "  const a = e.querySelector('a.result__a');"
        "  if (!a) return null;"
        "  const s = e.querySelector('.result__snippet');"
        "  return {title: a.textContent, href: a.href,"
        "          snippet: s ? s.textContent : ''};"
        "}).filter(Boolean)",
    )


def dedupe_hits(raw, limit, engine):
    results = []
    seen = set()
    for item in raw:
        href = (
            duckduckgo_url((item.get("href") or "").strip())
            if engine == "DuckDuckGo"
            else yandex_url((item.get("href") or "").strip(), item.get("path") or "")
        )
        if not href.startswith(("http://", "https://")):
            continue
        if href in seen:
            continue
        seen.add(href)
        results.append(
            {
                "title": (item.get("title") or "").strip(),
                "href": href,
                "snippet": re.sub(
                    r"^(Промо|Реклама)\s*",
                    "",
                    (item.get("snippet") or "").strip(),
                ),
            }
        )
        if len(results) >= limit:
            break
    return results


_TRANSLIT = {
    "а": "a", "б": "b", "в": "v", "г": "g", "д": "d", "е": "e", "ё": "e",
    "ж": "zh", "з": "z", "и": "i", "й": "i", "к": "k", "л": "l", "м": "m",
    "н": "n", "о": "o", "п": "p", "р": "r", "с": "s", "т": "t", "у": "u",
    "ф": "f", "х": "kh", "ц": "ts", "ч": "ch", "ш": "sh", "щ": "sch",
    "ъ": "", "ы": "y", "ь": "", "э": "e", "ю": "yu", "я": "ya",
}


def transliterate_ru(text):
    """Латинская запись русской строки для запасного поиска.

    DuckDuckGo плохо понимает кириллические названия брендов: по «бонга
    камс» первым шёл сайт-клон, а по «bonga kams» — настоящий. Яндекс
    понимает оригинал, но он не всегда доступен автоматическим запросам.
    """
    return "".join(_TRANSLIT.get(ch, ch) for ch in text.lower())


def registrable_domain(url):
    host = urlparse(url).netloc.lower().split(":")[0]
    if host.startswith("www."):
        host = host[4:]
    parts = host.split(".")
    if len(parts) >= 3 and parts[-2] in ("co", "com", "org", "net", "gov", "edu", "ac"):
        return ".".join(parts[-3:])
    return ".".join(parts[-2:]) if len(parts) >= 2 else host


def merge_hits(groups, limit):
    """Слить выдачи и поднять наверх сайт, который встретился чаще.

    Это не «угадывание домена»: адреса остаются из реальной выдачи. Но если
    по русскому названию первая ссылка — клон, а по латинской записи тот же
    бренд даёт несколько страниц одного домена, официальный сайт оказывается
    выше клона.
    """
    merged = []
    seen = set()
    for hits in groups:
        for hit in hits:
            if hit["href"] in seen:
                continue
            seen.add(hit["href"])
            merged.append(hit)
    counts = Counter(registrable_domain(hit["href"]) for hit in merged)
    merged.sort(key=lambda hit: -counts[registrable_domain(hit["href"])])
    return merged[:limit]


def send(payload):
    sys.stdout.write(json.dumps(payload, ensure_ascii=False) + "\n")
    sys.stdout.flush()


class Browser:
    def __init__(self):
        self.playwright = None
        self.browser = None
        self.context = None
        self.page = None
        self.visible = False
        self.attached = False

    def ensure(self, visible=False):
        # Уже открытый видимый браузер обслуживает и «тихие» запросы: поднимать
        # вторую копию Chrome ради чтения страницы незачем. Обратный переход
        # (тихий → видимый) требует перезапуска: headless-окна не видно.
        if self.page is not None and (self.visible or not visible):
            return
        if self.page is not None:
            self.close()
        from playwright.sync_api import sync_playwright

        self.playwright = sync_playwright().start()
        if visible:
            if self.attach_to_running_chrome():
                return
            if os.environ.get("IXI_BROWSER_ATTACH_ONLY", "").strip().lower() in (
                "1",
                "true",
                "yes",
            ):
                endpoint = os.environ.get("IXI_BROWSER_CDP", "http://127.0.0.1:9222")
                raise RuntimeError(
                    f"Chrome недоступен по CDP ({endpoint}); отдельный профиль IXI не запускался"
                )
            self.launch_visible()
            return
        # Chrome уже установлен; отдельные браузеры Playwright не нужны.
        self.browser = self.playwright.chromium.launch(channel="chrome", headless=True)
        # Настоящий User-Agent того же браузера: headless-вариант со словом
        # «Headless» поисковики распознают и подсовывают мусор вместо выдачи
        # (проверено 2026-10-29: Bing возвращал нерелевантные результаты без
        # всякой капчи). Это не обход проверки: капча, если появится, честно
        # возвращается ошибкой — см. маркеры в команде search.
        probe = self.browser.new_context().new_page()
        probe.goto("about:blank")
        user_agent = probe.evaluate("navigator.userAgent").replace(
            "HeadlessChrome", "Chrome"
        )
        probe.context.close()
        # Изолированный контекст: без профиля пользователя, cookies и паролей.
        self.context = self.browser.new_context(
            accept_downloads=False,
            java_script_enabled=True,
            user_agent=user_agent,
            locale="ru-RU",
        )
        self.page = self.context.new_page()
        self.page.set_default_timeout(15000)

    def attach_to_running_chrome(self):
        """Подключиться к уже запущенному Chrome по CDP, если он это разрешает.

        Такой Chrome — действительно браузер человека: его вкладки, его логины,
        его окно. Работает только когда Chrome запущен с
        `--remote-debugging-port` (обычный запуск порт не открывает), поэтому
        отказ здесь — норма, а не ошибка: ниже поднимается свой профиль.
        """
        endpoint = os.environ.get("IXI_BROWSER_CDP", "http://127.0.0.1:9222")
        try:
            browser = self.playwright.chromium.connect_over_cdp(endpoint)
        except Exception:
            return False
        contexts = browser.contexts or []
        context = contexts[0] if contexts else browser.new_context()
        self.browser = browser
        self.context = context
        self.page = context.pages[0] if context.pages else context.new_page()
        self.page.set_default_timeout(15000)
        self.visible = True
        self.attached = True
        return True

    def launch_visible(self):
        """Настоящее окно Chrome с постоянным профилем IXI.

        Профиль отдельный: личные cookies и пароли человека не читаются и не
        копируются, но входы, сделанные в окне IXI, переживают перезапуск.
        """
        profile = os.environ.get("IXI_BROWSER_PROFILE") or os.path.join(
            os.environ.get("LOCALAPPDATA") or tempfile.gettempdir(),
            "IXI",
            "browser-profile",
        )
        os.makedirs(profile, exist_ok=True)
        self.context = self.playwright.chromium.launch_persistent_context(
            profile,
            channel="chrome",
            headless=False,
            locale="ru-RU",
            # viewport=None — окно своего размера, а не навязанные 1280×720.
            viewport=None,
            # Развёрнутое окно: свёрнутое выглядит как «ничего не произошло»,
            # хотя работа идёт (просьба владельца, 2026-11-03).
            args=["--start-maximized"],
            accept_downloads=False,
        )
        self.browser = self.context.browser
        self.page = self.context.pages[0] if self.context.pages else self.context.new_page()
        # Первый запуск профиля дольше обычного: Chrome создаёт каталог и
        # показывает служебные вкладки. 15 секунд на навигацию не хватало —
        # проверено 2026-11-01 (первый `search` упал по таймауту, второй прошёл).
        self.page.set_default_timeout(30000)
        self.page.set_default_navigation_timeout(30000)
        self.visible = True

    def close(self):
        for item in (self.context, self.browser):
            try:
                if item is not None:
                    item.close()
            except Exception:
                pass
        try:
            if self.playwright is not None:
                self.playwright.stop()
        except Exception:
            pass
        self.playwright = self.browser = self.context = self.page = None
        self.visible = False
        self.attached = False


def main():
    for stream in (sys.stdin, sys.stdout, sys.stderr):
        try:
            stream.reconfigure(encoding="utf-8", errors="replace")
        except Exception:
            pass
    try:
        import playwright  # noqa: F401
    except Exception as error:
        send({"type": "error", "message": f"playwright недоступен: {error}"})
        return 1
    # Импорт — ещё не готовность: sync-API тянет greenlet с C-расширением, и
    # без него первый же поиск падает уже после «ready», где оболочка его не
    # ждёт и не может заменить интерпретатор. Проверяем, что драйвер стартует.
    try:
        from playwright.sync_api import sync_playwright

        probe = sync_playwright().start()
        probe.stop()
    except Exception as error:
        send({"type": "error", "message": f"playwright не работает: {error}"})
        return 1
    send({"type": "ready", "version": "playwright"})

    browser = Browser()
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            request = json.loads(line)
        except Exception as error:
            send({"type": "error", "message": f"некорректный JSON: {error}"})
            continue
        command = request.get("cmd")
        visible = bool(request.get("visible"))
        try:
            if command == "probe":
                browser.ensure(visible)
                send({"type": "probe", "version": "playwright", "url": browser.page.url})
            elif command == "open":
                browser.ensure(visible)
                browser.page.bring_to_front()
                browser.page.goto(request["url"], wait_until="domcontentloaded")
                send(
                    {
                        "type": "open",
                        "url": browser.page.url,
                        "title": browser.page.title(),
                        "visible": browser.visible,
                        "attached": browser.attached,
                    }
                )
            elif command == "state":
                # Что сейчас на экране браузера: адрес и заголовок.
                browser.ensure(visible)
                send(
                    {
                        "type": "state",
                        "url": browser.page.url,
                        "title": browser.page.title(),
                        "visible": browser.visible,
                    }
                )
            elif command == "tabs":
                browser.ensure(visible)
                pages = browser.context.pages if browser.context is not None else []
                send(
                    {
                        "type": "tabs",
                        "tabs": [
                            {
                                "url": page.url,
                                "title": page.title(),
                                "active": page is browser.page,
                            }
                            for page in pages
                        ],
                    }
                )
            elif command == "switch":
                browser.ensure(visible)
                target = str(request.get("target") or "").strip().lower()
                if not target:
                    raise ValueError("не указан номер, заголовок или адрес вкладки")
                pages = browser.context.pages if browser.context is not None else []
                index = int(target) - 1 if target.isdigit() else -1
                page = pages[index] if 0 <= index < len(pages) else None
                if page is None:
                    page = next(
                        (
                            candidate
                            for candidate in pages
                            if target in candidate.url.lower()
                            or target in candidate.title().lower()
                        ),
                        None,
                    )
                if page is None:
                    raise RuntimeError(f"вкладка не найдена: {target}")
                browser.page = page
                page.bring_to_front()
                send(
                    {
                        "type": "switch",
                        "url": page.url,
                        "title": page.title(),
                    }
                )
            elif command == "new_tab":
                browser.ensure(visible)
                url = str(request.get("url") or "").strip()
                if not url.startswith(("http://", "https://")):
                    raise ValueError("разрешены только http/https")
                page = browser.context.new_page()
                page.set_default_timeout(15000)
                page.set_default_navigation_timeout(30000)
                page.goto(url, wait_until="domcontentloaded")
                browser.page = page
                page.bring_to_front()
                send(
                    {
                        "type": "new_tab",
                        "url": page.url,
                        "title": page.title(),
                    }
                )
            elif command in ("back", "forward", "reload"):
                # История и обновление управляют текущей вкладкой, не создавая
                # новое окно Chrome.
                browser.ensure(visible)
                if command == "back":
                    browser.page.go_back(wait_until="domcontentloaded")
                elif command == "forward":
                    browser.page.go_forward(wait_until="domcontentloaded")
                else:
                    browser.page.reload(wait_until="domcontentloaded")
                send(
                    {
                        "type": command,
                        "url": browser.page.url,
                        "title": browser.page.title(),
                        "visible": browser.visible,
                    }
                )
            elif command == "click_text":
                # Нажать по видимому тексту: ссылка, кнопка или строка выдачи.
                # Селекторы не нужны — модель не знает вёрстку, а человек
                # нажимает именно по тексту.
                browser.ensure(visible)
                text = (request.get("text") or "").strip()
                if not text:
                    raise ValueError("пустой текст для нажатия")
                page = browser.page
                # Ссылку переходим напрямую по её href: клик по тексту часто
                # попадает в обёртку (заголовок выдачи, сниппет) и не меняет
                # страницу — проверено 2026-11-01: «нажато» без перехода.
                href = page.evaluate(
                    """(text) => {
                        const norm = (t) => (t || '').replace(/\\s+/g, ' ').trim().toLowerCase();
                        const want = norm(text);
                        const links = Array.from(document.querySelectorAll('a[href]'));
                        const exact = links.find((a) => norm(a.innerText) === want);
                        const partial = links.find((a) => norm(a.innerText).includes(want));
                        const target = exact || partial;
                        return target ? target.href : null;
                    }""",
                    text,
                )
                if isinstance(href, str):
                    # Выдача Яндекса у рекламных карточек ведёт через
                    # счётчик yabs.yandex.ru: без раскрытия открылась бы не
                    # найденная страница, а редирект.
                    href = yandex_url(href)
                if isinstance(href, str) and href.startswith(("http://", "https://")):
                    page.goto(href, wait_until="domcontentloaded")
                    # Заголовок появляется не в тот же миг: короткое ожидание,
                    # иначе ответ «нажато» без подтверждения, куда пришли.
                    for _ in range(20):
                        if page.title():
                            break
                        page.wait_for_timeout(250)
                    send(
                        {
                            "type": "click_text",
                            "url": page.url,
                            "title": page.title(),
                            "via": "link",
                        }
                    )
                else:
                    clicked = False
                    for locator in (
                        page.get_by_role("button", name=text, exact=False),
                        page.get_by_text(text, exact=False),
                    ):
                        try:
                            locator.first.click(timeout=6000)
                            clicked = True
                            break
                        except Exception:
                            continue
                    if not clicked:
                        raise RuntimeError(f"на странице нет элемента с текстом «{text}»")
                    try:
                        page.wait_for_load_state("domcontentloaded", timeout=15000)
                    except Exception:
                        pass
                    send(
                        {
                            "type": "click_text",
                            "url": page.url,
                            "title": page.title(),
                            "via": "click",
                        }
                    )
            elif command == "text":
                browser.ensure(visible)
                selector = request.get("selector") or "body"
                text = browser.page.inner_text(selector)
                send({"type": "text", "text": text[:200000]})
            elif command == "click":
                browser.ensure(visible)
                browser.page.click(request["selector"])
                send({"type": "click", "ok": True})
            elif command == "fill":
                browser.ensure(visible)
                browser.page.fill(request["selector"], request["text"])
                send({"type": "fill", "ok": True})
            elif command == "press":
                browser.ensure(visible)
                browser.page.press(request.get("selector") or "body", request["key"])
                send({"type": "press", "ok": True})
            elif command == "search":
                # Первый поисковик — Яндекс (выбор владельца, 2026-11-03).
                # Автоматические запросы он иногда ограничивает страницей 429
                # или капчей; тогда честный путь — запасная выдача
                # DuckDuckGo HTML, а не ложное «ничего не найдено».
                browser.ensure(visible)
                query = request["query"].strip()
                if not query:
                    raise ValueError("пустой запрос")
                limit = min(int(request.get("limit") or 8), 10)
                # Окно на переднем плане: иначе поиск идёт, а человек видит
                # свёрнутый браузер и решает, что ничего не случилось.
                browser.page.bring_to_front()
                engine = "Яндекс"
                yandex_blocked = False
                browser.page.goto(
                    "https://yandex.ru/search/?text=" + quote_plus(query),
                    wait_until="domcontentloaded",
                )
                # Яндекс после загрузки сам меняет адрес и перерисовывает
                # выдачу: без ожидания карточек контекст выполнения
                # уничтожается на середине разбора.
                try:
                    browser.page.wait_for_selector("li.serp-item", timeout=15000)
                except Exception:
                    pass
                try:
                    raw = read_yandex(browser.page)
                except Exception:
                    # Контекст сменился посреди разбора — ещё одна попытка
                    # после паузы: обычно выдача уже на месте.
                    time.sleep(1.0)
                    raw = read_yandex(browser.page)
                results = dedupe_hits(raw, limit, engine)
                if not results:
                    body = browser.page.inner_text("body")
                    yandex_blocked = is_block_page(browser.page.title(), body)
                    # Запасная выдача нужна и при ограничении, и при пустой
                    # разметке: вторая отличает «не нашлось» от «поиск не
                    # состоялся» без догадок.
                    engine = "DuckDuckGo"

                    def duck_search(term):
                        browser.page.goto(
                            "https://html.duckduckgo.com/html/?q=" + quote_plus(term),
                            wait_until="domcontentloaded",
                        )
                        try:
                            browser.page.wait_for_selector(".result", timeout=15000)
                        except Exception:
                            pass
                        return dedupe_hits(
                            read_duckduckgo(browser.page), limit, engine
                        )

                    groups = [duck_search(query)]
                    translit = transliterate_ru(query)
                    if any("\u0400" <= ch <= "\u04ff" for ch in query) and (
                        translit != query.lower()
                    ):
                        groups.append(duck_search(translit))
                    results = merge_hits(groups, limit)
                    if not results:
                        body = browser.page.inner_text("body")
                        if yandex_blocked or is_block_page(
                            browser.page.title(), body
                        ):
                            raise RuntimeError(
                                "поисковики ограничили запросы (429/капча); "
                                "поиск не состоялся"
                            )
                send(
                    {
                        "type": "search",
                        "results": results,
                        "engine": engine,
                        "visible": browser.visible,
                        "url": browser.page.url,
                    }
                )
            elif command == "links":
                browser.ensure(visible)
                links = browser.page.eval_on_selector_all(
                    "a[href]", "els => els.map(e => ({href: e.href, text: e.innerText}))"
                )
                send({"type": "links", "links": links[:500]})
            elif command == "screenshot":
                browser.ensure(visible)
                data = browser.page.screenshot(full_page=False)
                send({"type": "screenshot", "png": base64.b64encode(data).decode("ascii")})
            elif command == "close":
                browser.close()
                send({"type": "close", "ok": True})
            elif command == "shutdown":
                browser.close()
                return 0
            else:
                send({"type": "error", "message": f"неизвестная команда: {command}"})
        except Exception as error:
            send({"type": "error", "message": f"{command}: {error}"})
    browser.close()
    return 0


if __name__ == "__main__":
    sys.exit(main())
