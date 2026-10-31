"""Browser worker для IXI (Шаг 12.6.1.7).

Playwright + установленный Chrome, изолированный контекст по умолчанию.
Обмен — построчный JSON через stdin/stdout. Содержимое страниц считается
недоверенным: воркер только выполняет явные команды, не меняет разрешения
и не обходит CAPTCHA/MFA.
"""

import base64
import json
import sys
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

    def ensure(self):
        if self.page is not None:
            return
        from playwright.sync_api import sync_playwright

        self.playwright = sync_playwright().start()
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
        try:
            if command == "probe":
                browser.ensure()
                send({"type": "probe", "version": "playwright", "url": browser.page.url})
            elif command == "open":
                browser.ensure()
                browser.page.goto(request["url"], wait_until="domcontentloaded")
                send({"type": "open", "url": browser.page.url, "title": browser.page.title()})
            elif command == "text":
                browser.ensure()
                selector = request.get("selector") or "body"
                text = browser.page.inner_text(selector)
                send({"type": "text", "text": text[:200000]})
            elif command == "click":
                browser.ensure()
                browser.page.click(request["selector"])
                send({"type": "click", "ok": True})
            elif command == "fill":
                browser.ensure()
                browser.page.fill(request["selector"], request["text"])
                send({"type": "fill", "ok": True})
            elif command == "press":
                browser.ensure()
                browser.page.press(request.get("selector") or "body", request["key"])
                send({"type": "press", "ok": True})
            elif command == "search":
                # Движок выбран по поведению с headless-браузером, проверено
                # 2026-10-29: DuckDuckGo (включая /lite) и Яндекс показывают
                # капчу, Mojeek отдаёт 403, Bing отдаёт выдачу без проверки.
                browser.ensure()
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
                send({"type": "search", "results": results})
            elif command == "links":
                browser.ensure()
                links = browser.page.eval_on_selector_all(
                    "a[href]", "els => els.map(e => ({href: e.href, text: e.innerText}))"
                )
                send({"type": "links", "links": links[:500]})
            elif command == "screenshot":
                browser.ensure()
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
