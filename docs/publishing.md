# Выпуск Stream Player

## GitHub

Версия EXE и имя портативного ZIP берутся из `Cargo.toml`. Для MSIX отдельно задаётся четырёхкомпонентная версия Store. Для нового выпуска обновите её вместе с записью проекта в `Cargo.lock`. Упаковщик сверяет версию EXE с Cargo и проверяет библиотеки по SHA-256.

1. После выбора адреса GitHub выполните `.\.github\set-workflow-badge.ps1 -Repository владелец/репозиторий`, подставив свой адрес в формате `owner/repo`. Обе версии README получат ссылку на статус workflow.
2. В исходный коммит включите исходники, `Cargo.lock`, `.github`, `packaging`, `docs`, `AGENTS.md` и `LICENSE`. Каталоги сборки и локальные ключи исключены через `.gitignore`.
3. После отправки исходников дождитесь **Actions → Windows**. Для публичного ZIP выберите **Run workflow** на ветке `master`, оставьте поле версии MSIX пустым и включите `sign_portable`. Сценарий собирает приложение, запускает тесты, подписывает EXE и проверяет Authenticode и метку времени перед упаковкой.
4. В GitHub Releases выберите тег соответствующего коммита и прикрепите внутренний файл `StreamPlayer-<версия>-windows-x64.zip` из артефакта `stream-player-windows-x64`. Для тестовой сборки без подписи отключите `sign_portable`. Такой ZIP попадает в артефакт `stream-player-windows-x64-unsigned`. Для локальной сборки используйте [инструкции по упаковке](build.md#портативный-zip).

### Подпись портативной версии

1. В Azure создайте ресурс **Artifact Signing**, пройдите проверку издателя и создайте профиль сертификата **Public Trust**. Возьмите региональный endpoint из ресурса. [Настройка Azure Artifact Signing](https://learn.microsoft.com/en-us/azure/artifact-signing/quickstart)
2. В Microsoft Entra зарегистрируйте приложение для GitHub Actions. На профиле сертификата выдайте его service principal роль **Artifact Signing Certificate Profile Signer**. В **Certificates & secrets → Federated credentials → Add credential** выберите **Other issuer**. Укажите издателя токенов `https://token.actions.githubusercontent.com`, аудиторию `api://AzureADTokenExchange` и субъект `repo:bifrurcated@55530887/StreamPlayer@1483073914:environment:windows-signing`. При переносе репозитория возьмите актуальный префикс субъекта из настроек OIDC GitHub. [Федерация в Entra](https://learn.microsoft.com/en-us/entra/workload-id/workload-identity-federation-create-trust#other-identity-providers) · [OIDC GitHub](https://docs.github.com/en/actions/reference/security/oidc#immutable-subject-claims) · [Роли Artifact Signing](https://learn.microsoft.com/en-us/azure/artifact-signing/tutorial-assign-roles)
3. В **Settings → Environments → windows-signing** добавьте секреты и переменные из таблицы. В **Deployment branches and tags** разрешите ветку `master`. GitHub Actions получает временный токен Azure через OIDC.

| Тип | Название | Значение |
| --- | --- | --- |
| Secret | `AZURE_CLIENT_ID` | Application (client) ID приложения Entra |
| Secret | `AZURE_TENANT_ID` | Directory (tenant) ID |
| Secret | `AZURE_SUBSCRIPTION_ID` | ID подписки с ресурсом Artifact Signing |
| Variable | `ARTIFACT_SIGNING_ENDPOINT` | Endpoint региона, например `https://eus.codesigning.azure.net/` |
| Variable | `ARTIFACT_SIGNING_ACCOUNT` | Имя ресурса Artifact Signing |
| Variable | `ARTIFACT_SIGNING_PROFILE` | Имя профиля сертификата Public Trust |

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
