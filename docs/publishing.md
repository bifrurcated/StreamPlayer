# Выпуск Stream Player

## GitHub

Версия EXE и имя портативного ZIP берутся из `Cargo.toml`. Для MSIX отдельно задаётся четырёхкомпонентная версия Store. Для нового выпуска обновите её вместе с записью проекта в `Cargo.lock`. Упаковщик сверяет версию EXE с Cargo и проверяет библиотеки по SHA-256.

1. После выбора адреса GitHub выполните `.\.github\set-workflow-badge.ps1 -Repository владелец/репозиторий`, подставив свой адрес в формате `owner/repo`. Обе версии README получат ссылку на статус workflow.
2. В исходный коммит включите исходники, `Cargo.lock`, `.github`, `packaging`, `docs`, `AGENTS.md` и `LICENSE`. Каталоги сборки и локальные ключи исключены через `.gitignore`.
3. После отправки исходников дождитесь **Actions → Windows**. Для публичного ZIP выберите **Run workflow** на ветке `master`, оставьте поле версии MSIX пустым и включите `sign_portable`. Сценарий собирает приложение, запускает тесты, подписывает EXE и проверяет Authenticode и метку времени перед упаковкой.
4. В GitHub Releases выберите тег соответствующего коммита и прикрепите внутренний файл `StreamPlayer-<версия>-windows-x64.zip` из артефакта `stream-player-windows-x64`. Для тестовой сборки без подписи отключите `sign_portable`. Такой ZIP попадает в артефакт `stream-player-windows-x64-unsigned`. Для локальной сборки используйте [инструкции по упаковке](build.md#портативный-zip).

### Подпись портативной версии

1. После одобрения заявки SignPath Foundation подключите проект к **Trusted Build System → GitHub.com**. Для подписи выберите GitHub-репозиторий `bifrurcated/StreamPlayer`, ветку `master` и GitHub-hosted runners. Установите для выпуска политику подписи с сертификатом фонда и ручным одобрением каждого запроса. Выдайте токен CI-пользователю с правом отправлять запросы по этой политике. [Интеграция SignPath с GitHub](https://docs.signpath.io/trusted-build-systems/github) · [Политики подписи](https://docs.signpath.io/projects)
2. Создайте конфигурацию артефакта на основе [`stream-player-exe.xml`](https://github.com/bifrurcated/StreamPlayer/blob/master/.signpath/stream-player-exe.xml). GitHub передаёт ZIP со своим EXE и версию из метаданных собранного файла. SignPath сверяет имя продукта, имя файла и версию.
3. В **Settings → Environments → windows-signing** добавьте секрет и переменные из таблицы. Окружение ограничено веткой `master`.

| Тип | Название | Значение |
| --- | --- | --- |
| Secret | `SIGNPATH_API_TOKEN` | Токен отправителя запросов |
| Variable | `SIGNPATH_ORGANIZATION_ID` | Идентификатор организации SignPath |
| Variable | `SIGNPATH_PROJECT_SLUG` | Slug проекта, например `stream-player` |
| Variable | `SIGNPATH_SIGNING_POLICY_SLUG` | Slug политики, например `release-signing` |
| Variable | `SIGNPATH_ARTIFACT_CONFIGURATION_SLUG` | Slug конфигурации артефакта, например `stream-player-exe` |

Запустите **Actions → Windows** на `master` с включённым `sign_portable`. Одобрите запрос в SignPath, пока задание ожидает подпись. После проверки Authenticode и метки времени Actions упакует подписанный EXE. [Процесс одобрения](https://docs.signpath.io/projects#approval-process)

### Code signing policy

Stream Player is preparing to apply for free code signing from SignPath Foundation. This policy describes the intended process for releases signed after acceptance.

- We sign `stream-player.exe` built from this repository on GitHub-hosted Windows runners. The portable ZIP may contain separately distributed runtimes and libraries.
- [bifrurcated](https://github.com/bifrurcated) maintains the repository, reviews outside contributions and approves signing requests. Accounts with access to source or signing are required to use multifactor authentication.
- The workflow verifies Authenticode and the timestamp before packaging. Signed releases will carry the attribution “Free code signing provided by [SignPath.io](https://signpath.io/), certificate by [SignPath Foundation](https://signpath.org/)”.
- The [privacy policy](privacy.md) describes network requests and third-party services used by Stream Player.

## Microsoft Store

Для продукта типа **MSIX or PWA app** зарезервировано имя **TW Stream Player**. В **Product identity** нужны `Package/Identity/Name`, `Package/Identity/Publisher` и `Package/Properties/PublisherDisplayName`. Эти значения публичны. [Регистрация имени](https://learn.microsoft.com/en-us/windows/apps/publish/publish-your-app/msix/reserve-your-apps-name)

Вариант для GitHub Actions использует переменные репозитория `STORE_IDENTITY_NAME`, `STORE_PUBLISHER` и `STORE_PUBLISHER_DISPLAY_NAME`. Заполните их значениями из Partner Center и запустите **Windows** с версией MSIX. У версии четыре числа, первое положительное, последнее равно нулю. Для каждого обновления увеличивайте версию. [Версии пакетов](https://learn.microsoft.com/en-us/windows/apps/publish/publish-your-app/package-version-numbering?pivots=store-installer-msix)

Для локальной сборки нужны PowerShell 7.3 или новее, Windows SDK, Rust x64 и портативный ZIP из текущих исходников. Упаковщик собирает отдельный EXE с флагом Cargo `official-only`, а из ZIP берёт общие ресурсы, загрузчик WebView2 и лицензии. Для GNU передайте `-Target x86_64-pc-windows-gnu`. Команда запросит значения из Partner Center. Если зарезервированное отображаемое имя отличается, передайте его через `-DisplayName`.

```powershell
$zip = Get-Item (Read-Host 'Путь к портативному ZIP')
.\packaging\store\package.ps1 -PortableZip $zip.FullName `
    -IdentityName (Read-Host 'Identity Name') -Publisher (Read-Host 'Identity Publisher') `
    -PublisherDisplayName (Read-Host 'PublisherDisplayName') -StoreVersion (Read-Host 'Версия MSIX')
```

В `dist` появится пакет x64 с приложением, DLL, лицензиями и значками. Манифест указывает 30 вариантов языка интерфейса и `runFullTrust` для классического Win32-приложения. При проверке возможности в Partner Center укажите, что плеер использует нативное окно и WebView2. Пакет для распространения в Store подписывает Microsoft. Для проверки установки на отдельном ПК нужна копия пакета с доверенной тестовой подписью. Проверьте запуск, воспроизведение, вход и выход, поиск через Helix и обновление установленной версии. [Проверка классического приложения](https://learn.microsoft.com/en-us/windows/apps/distribute-through-store/how-to-distribute-your-win32-app-through-microsoft-store) · [Загрузка MSIX](https://learn.microsoft.com/en-us/windows/apps/publish/publish-your-app/msix/upload-app-packages)

## Карточка приложения

**Название** — TW Stream Player. **Языки интерфейса** перечислены в [руководстве пользователя](user-guide.md#язык-интерфейса). **Краткое описание** — «Плеер для просмотра трансляций Twitch и общения в чате на ПК с Windows».

**Описание** — «Смотрите прямые эфиры и записи Twitch, открывайте чат и находите каналы по названию. Видео воспроизводится в официальном плеере Twitch. Войти в Twitch можно из настроек приложения».

**English description** — “Watch live Twitch streams and past broadcasts on Windows. Sign in to browse channels, watch with the official Twitch player and open chat. Choose from 30 interface languages.”

Снимок окна выбора языка на английском находится в репозитории в `packaging/store/listing/display-language.png` (1536 × 816). Подпись для английской карточки — “Choose a display language or follow your Windows language setting.” [Требования к снимкам Store](https://learn.microsoft.com/en-us/windows/apps/publish/publish-your-app/msix/screenshots-and-images)

В Partner Center добавьте действующий контакт поддержки, публичный HTTPS-адрес [политики конфиденциальности](privacy.md) и снимки актуального интерфейса, на публикацию содержимого которых у вас есть права. Заполните анкету возрастного рейтинга с учётом пользовательских трансляций и чата. Для проверки опишите запуск в гостевом режиме и функции, требующие аккаунт Twitch. [Сведения о поддержке и конфиденциальности](https://learn.microsoft.com/en-us/windows/apps/publish/publish-your-app/msix/support-info)

Перед распространением проверьте регистрацию OAuth своего приложения в Twitch и условия использования сторонних сервисов. В Web используется встроенный плеер Twitch. Вариант для Microsoft Store запрашивает описание, баннеры, соцссылки и чат записей через внутренний GraphQL Twitch. Публичное распространение с этими запросами требует предварительного письменного разрешения Twitch. В полной портативной версии нативное воспроизведение и часть каталога также используют интерфейсы веб-клиента Twitch. [Соглашение Twitch](https://legal.twitch.com/en/legal/developer-agreement/) · [Состав поставки](build.md#портативный-zip)
