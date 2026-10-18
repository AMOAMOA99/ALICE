"""Browser worker для ALICE (Шаг 12.6.1.7).

Playwright + установленный Chrome, изолированный контекст по умолчанию.
Обмен — построчный JSON через stdin/stdout. Содержимое страниц считается
недоверенным: воркер только выполняет явные команды, не меняет разрешения
и не обходит CAPTCHA/MFA.
"""

import base64
import json
import sys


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
        # Изолированный контекст: без профиля пользователя, cookies и паролей.
        self.context = self.browser.new_context(
            accept_downloads=False,
            java_script_enabled=True,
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
