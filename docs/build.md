# Сборка и упаковка

## Сборка и тесты

Целевая платформа — `x86_64-pc-windows-msvc`. Требуются rustup, Build Tools для Visual Studio с компонентом **Разработка классических приложений на C++** и Windows SDK. Команды выполняются в PowerShell из корня репозитория. [rustup](https://rustup.rs/) · [Build Tools](https://visualstudio.microsoft.com/downloads/)

```powershell
rustup toolchain install stable-x86_64-pc-windows-msvc --profile minimal
cargo +stable-x86_64-pc-windows-msvc build --release --locked
cargo +stable-x86_64-pc-windows-msvc test --release --locked
```

GitHub Actions использует MSVC для сборки и тестов при отправке изменений в ветку и в pull request. Успешные запуски в ветке master сохраняют зависимости Cargo и их скомпилированные артефакты для следующих запусков. Первый запуск на новой версии Rust заполняет кэш заново. Для получения ZIP с тега запустите Windows вручную.

Флаг Cargo `official-only` выбирает официальный плеер Twitch и Helix при компиляции. Через Twitch GraphQL загружаются описание, баннеры и соцссылки канала, а также история чата записей.

```powershell
cargo build --release --locked --features official-only --target-dir target/official-only
cargo test --release --locked --features official-only
```

Без флага доступны прежние режимы HLS и Web. Упаковщик Microsoft Store включает флаг автоматически.

Сборки для GitHub Releases и Microsoft Store описаны в [руководстве по выпуску](publishing.md).

### Локальная сборка с GNU

Если в рабочей копии уже есть Cargo, rustup и LLVM-MinGW в `.build-tools`, откройте отдельное окно PowerShell в корне репозитория. Укажите установленную папку LLVM-MinGW. Параметры `RUSTFLAGS` выбирают компоновщик `rust-lld` и библиотеки из набора Rust для Windows GNU.

```powershell
$toolsDir = (Resolve-Path .\.build-tools).Path
$env:CARGO_HOME = Join-Path $toolsDir 'cargo'
$env:RUSTUP_HOME = Join-Path $toolsDir 'rustup'
$env:RUSTUP_TOOLCHAIN = 'stable-x86_64-pc-windows-gnu'
$mingwBin = Join-Path $toolsDir 'llvm-mingw-20261117-msvcrt-x86_64\bin'
$env:Path = "$env:CARGO_HOME\bin;$mingwBin;$env:Path"
$env:RUSTFLAGS = '-C link-self-contained=yes -C linker=rust-lld'

cargo build --release --locked
cargo test --release --locked
```

Сетевые тесты используют локальные HTTP-серверы на `127.0.0.1`.

Для проверки установки обновления запустите `powershell.exe -NoProfile -File packaging/test-install-update.ps1`. Тест создаёт две временные версии приложения, проверяет перезапуск, сохранение пользовательского файла и откат при блокировке DLL.

## Портативный ZIP

Встроенная проверка обновлений использует стабильные релизы репозитория `bifrurcated/StreamPlayer`. У релиза с тегом `vX.Y.Z` должен быть архив `StreamPlayer-X.Y.Z-windows-x64.zip` с той же версией в ресурсах EXE. Плеер проверяет размер и SHA-256 из метаданных вложения GitHub.

Для портативного ZIP нужны следующие файлы в папке `dist/hls-runtime`.

- `libmpv-2.dll` находится в корне архива `mpv-dev-x86_64-20261111-git-bcde6b93cc.7z`. [Сборка mpv от shinchiro](https://github.com/shinchiro/mpv-winbuild-cmake/releases/tag/20261111)
- `vulkan-1.dll` находится в папке `x64` внутри `VulkanRT-X64-1.4.357.0-Components.zip`. [Vulkan Runtime 1.4.357.0 от LunarG](https://vulkan.lunarg.com/sdk/home)
- В `telegram-runtime` входят `tor.exe`, `lyrebird.exe` и их лицензии. Для локального запуска из Cargo скопируйте эту папку рядом с `stream-player.exe`. [Tor Expert Bundle 16.0.3](https://archive.torproject.org/tor-package-archive/torbrowser/16.0.3/)

В PowerShell 7.3 или новее команда `.\packaging\fetch-runtime.ps1 -Destination dist/hls-runtime` загружает эти архивы и проверяет их SHA-256. Упаковщик проверяет хеши обеих DLL и добавляет загрузчик WebView2 из зависимости, закреплённой в `Cargo.lock`. Можно передать другую папку через `-HlsRuntimeDirectory`. Если `dist/hls-runtime` отсутствует, упаковщик ищет DLL в последней распакованной сборке в `dist`.

```powershell
.\packaging\package.ps1 -Target x86_64-pc-windows-msvc -ExecutablePath target\release\stream-player.exe
```

Для GNU-сборки укажите `-Target x86_64-pc-windows-gnu` в том же сеансе PowerShell. Результат — `dist/StreamPlayer-<версия>-windows-x64.zip`.

Лицензия MIT для кода Stream Player находится в корне репозитория и архива. Уведомления и лицензии сторонних компонентов находятся в `packaging` в репозитории и в папке `licenses` внутри ZIP. [Лицензия Stream Player](../LICENSE)

## Шрифт интерфейса

Встроенный шрифт содержит иероглифы, кану и хангыль из каталогов переводов. После изменения набора символов пересоберите его командой `python packaging/subset-ui-font.py путь/к/NotoSansCJKjp-Regular.otf`. Для этой операции использован FontTools 4.69.1. Сценарий проверяет SHA-256 исходного файла. [Noto Sans CJK JP 2.004](https://github.com/notofonts/noto-cjk/blob/Sans2.004/Sans/OTF/Japanese/NotoSansCJKjp-Regular.otf)

## Размещение страницы плеера

При локальной разработке приложение раздаёт встроенную страницу через `localhost` на свободном порту. Для размещения на собственном домене опубликуйте каталог `embed/` из архива по HTTPS. Укажите URL файла `index.html` в переменной `STREAMDESK_EMBED_URL`. Значение при запуске имеет приоритет над значением при сборке. Страница передаёт имя своего домена в параметре `parent`. [Документация Twitch Embed](https://dev.twitch.tv/docs/embed/)

## Настройка OAuth

Для собственной регистрации приложения в Twitch выберите тип **Public** и укажите адрес возврата `http://localhost:17563/oauth/callback`. Публичный Client ID задаётся при сборке через `TWITCH_CLIENT_ID` или в файле `twitch-client-id.txt` рядом с EXE. [Консоль Twitch](https://dev.twitch.tv/console/apps)

Stream Player открывает страницу Twitch в окне WebView2 с отдельным профилем. Приложение перехватывает переход на зарегистрированный адрес возврата внутри окна, проверяет параметр `state` и обменивает код на токены с PKCE. Локальный HTTP-сервер для входа не требуется. После подтверждения аккаунта тот же профиль используется плеером, чатом и страницами Twitch. [Документация Twitch](https://dev.twitch.tv/docs/authentication/getting-tokens-oauth/#pkce-enhanced-authorization-code-grant-flow)


### Собственный сервер плейлистов Twitch

Портативная сборка по умолчанию использует публичный гостевой сервер Luminous для пунктов **1080p Proxy** и **1440p Proxy**. Издатель может разместить [обработчик плейлистов](twitch-playlist-worker.mjs) как Cloudflare Worker в своём аккаунте. Он принимает `GET /live/<канал>`, запрашивает у Twitch гостевой токен и возвращает главный HLS-плейлист. Разрешения зависят от выдачи Twitch для места размещения сервера.

Перед сборкой задайте `$env:STREAM_PLAYER_PLAYLIST_RELAY = 'https://имя-вашего-сервера'` в PowerShell. Используйте HTTPS-адрес без пути и параметров. Адрес встраивается в приложение вместо Luminous. Зрителям достаточно выбрать качество. Указанный зрителем HTTP-прокси имеет приоритет.
