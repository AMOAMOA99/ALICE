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
import sys
import tempfile
from urllib.parse import parse_qs, quote_plus, urlparse


def unwrap_bing(href):
    """Раскрыть переходник Bing в настоящий адрес страницы.

    Выдача отдаёт ссылки вида bing.com/ck/a?...&u=a1<base64url>: без раскрытия
    модель открывала бы не найденную страницу, а переходник поисковика.
    """
    if "bing.com/ck/" not in href:
        return href
    try:
        token = parse_qs(urlparse(href).query).get("u", [""])[0]
        if token.startswith("a1"):
            token = token[2:]
        pad = "=" * (-len(token) % 4)
        real = base64.urlsafe_b64decode(token + pad).decode("utf-8", "replace")
        return real if real.startswith("http") else href
    except Exception:
        return href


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
                    # Выдача Bing отдаёт переходник ck/a: без раскрытия
                    # открылась бы не найденная страница, а редирект.
                    href = unwrap_bing(href)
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
                # Движок выбран по поведению с headless-браузером, проверено
                # 2026-10-29: DuckDuckGo (включая /lite) и Яндекс показывают
                # капчу, Mojeek отдаёт 403, Bing отдаёт выдачу без проверки.
                browser.ensure(visible)
                query = request["query"].strip()
                if not query:
                    raise ValueError("пустой запрос")
                limit = min(int(request.get("limit") or 8), 10)
                browser.page.goto(
                    "https://www.bing.com/search?q=" + quote_plus(query),
                    wait_until="domcontentloaded",
                )
                raw = browser.page.eval_on_selector_all(
                    # textContent, а не innerText: у скрытых элементов
                    # innerText пуст, textContent отдаёт текст как есть.
                    "li.b_algo",
                    "els => els.map(e => {"
                    "  const a = e.querySelector('h2 a');"
                    "  if (!a) return null;"
                    "  const s = e.querySelector('.b_caption p, p');"
                    "  return {title: a.textContent, href: a.href,"
                    "          snippet: s ? s.textContent : ''};"
                    "}).filter(Boolean)",
                )
                if not raw:
                    # Пустая разметка может значить и «ничего не найдено», и
                    # «поисковик требует проверку». Подменять второе первым —
                    # ложь, на которой модель скажет «не нашла» там, где поиск
                    # вообще не состоялся.
                    body = browser.page.inner_text("body").lower()
                    markers = ("captcha", "робот", "unusual traffic",
                               "подтвердите", "confirm you are human")
                    if any(marker in body for marker in markers):
                        raise RuntimeError("поисковик требует проверку: поиск не состоялся")
                results = []
                seen = set()
                for item in raw:
                    href = unwrap_bing((item.get("href") or "").strip())
                    if not href.startswith(("http://", "https://")):
                        continue
                    if href in seen:
                        continue
                    seen.add(href)
                    results.append(
                        {
                            "title": (item.get("title") or "").strip(),
                            "href": href,
                            "snippet": (item.get("snippet") or "").strip(),
                        }
                    )
                    if len(results) >= limit:
                        break
                send({"type": "search", "results": results, "visible": browser.visible})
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
