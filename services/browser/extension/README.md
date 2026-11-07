# IXI Internet Bridge (Chrome)

Расширение позволяет `internet` управлять вкладками текущего профиля Chrome.
Оно обменивается командами только с IXI daemon через loopback
`http://127.0.0.1:43444`; сервер слушает только `127.0.0.1` и проверяет Origin
расширения и локальный токен. Внешний сервис/облако не используется.

## Установка для разработки

1. Упаковать IXI через `scripts/package_electron.ps1`.
2. Открыть `chrome://extensions` в Chrome и включить **Developer mode**.
3. Нажать **Load unpacked** и выбрать:
   `dist\IXI\resources\browser-extension`.
4. Разрешить расширению доступ к вкладкам и сайтам, когда Chrome покажет запрос.
5. Запустить IXI с переменными выбора режима:

   ```powershell
   $env:IXI_BROWSER_EXTENSION = "1"
   $env:IXI_BROWSER_ATTACH_ONLY = "1"
   & "$env:LOCALAPPDATA\Programs\IXI\IXI.exe"
   ```

   Для dev-сборки укажи путь к `dist\IXI\IXI.exe`.

Для ручной проверки из checkout можно выбрать `services\browser\extension`.
Пока расширение не загружено, режим extension сообщит о недоступности и не
переключится молча на отдельный профиль Playwright.

## Действия

`search`, `open`, `new_tab`, `read`, `click`, `fill`, `press`, `links`, `tabs`,
`switch`, `state`, `back`, `forward`, `reload`. Поиск и дальнейшие действия идут
в выбранных вкладках Chrome. Парольные поля действие `fill` не заполняет.
